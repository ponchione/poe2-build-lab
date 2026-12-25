pub mod bundles;
mod bundles_codec;
pub mod dat64;
pub mod game_assets;
mod game_assets_decode;
mod game_assets_manifest;
mod lua_dump;
mod overlay;
mod overlay_enrich;
mod pob_tree;
mod skilltree;
mod skilltree_overrides;
mod skilltree_schema;
mod tables;
#[cfg(test)]
mod tests;
mod types;
mod util;
mod world_areas;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

use crate::config::{WorkspacePaths, utc_now_iso8601};
use crate::db::{
    CoverageStatusCounts, IndexDb, SCHEMA_VERSION, default_db_path, default_overlay_path,
    dump_script_path, skilltree_data_path,
};

use lua_dump::LuaGamedataDump;
use overlay::apply_overlay;
use skilltree::insert_skilltree;
use skilltree_schema::SkilltreeExport;
use tables::TableInserter;
use types::IngestTally;

pub use game_assets::{
    ExtractAssetsOptions, ExtractAssetsReport, GAME_ASSETS_MANIFEST_VERSION, GameAssetsManifest,
    ItemArtEntry, SupportArtEntry, default_game_assets_dir, extract_game_assets,
    load_game_assets_manifest,
};
pub use overlay::{OverlayEntity, OverlayFile};
pub(crate) use overlay_enrich::{extract_overlay_unique_lines_from_raw, strip_leading_pob_tags};
pub use pob_tree::{PobTreeJson, parse_granted_passive_points_from_stats, pob2_tree_json_path};
pub use types::{IngestCounts, IngestOptions, IngestReport, IngestTimings, IngestUpstreamMeta};
pub(crate) use util::push_unique;
pub use util::{clean_skilltree_stat_text, fold_diacritics_lower, sha256_hex};

/// Uniquely named temporary path, removed on drop if the file is still there.
struct TempFile(PathBuf);

impl TempFile {
    fn new(dir: &Path, stem: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Self(dir.join(format!("{stem}.{}.{nanos}", std::process::id())))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn load_skilltree(paths: &WorkspacePaths) -> Result<(SkilltreeExport, String)> {
    let path = skilltree_data_path(paths);
    let bytes = fs::read(&path).with_context(|| format!("failed to read {}", path.display()))?;
    let sha256 = sha256_hex(&bytes);
    let mut skilltree: SkilltreeExport = serde_json::from_slice(&bytes)
        .with_context(|| format!("failed to parse {}", path.display()))?;
    let pob_tree_path = pob2_tree_json_path(paths);
    if pob_tree_path.is_file() {
        let pob_tree = PobTreeJson::load(&pob_tree_path)?;
        pob_tree::reconcile_skilltree_export(&mut skilltree, &pob_tree);
    }
    Ok((skilltree, sha256))
}

fn timed_ms<T>(run: impl FnOnce() -> T) -> (T, u64) {
    let start = Instant::now();
    let value = run();
    (value, start.elapsed().as_millis() as u64)
}

/// Runs the full M2.1 ingest pipeline and atomically writes `data/poe2.db`.
pub fn run_ingest(paths: &WorkspacePaths, options: &IngestOptions) -> Result<IngestReport> {
    let total_start = Instant::now();
    let lock = paths.load_vendor_lock()?;

    let db_path = options
        .db_path
        .clone()
        .unwrap_or_else(|| default_db_path(paths));
    let overlay_path = options
        .overlay_path
        .clone()
        .unwrap_or_else(|| default_overlay_path(paths));

    let db_dir = db_path
        .parent()
        .context("output database path must have a parent directory")?;
    fs::create_dir_all(db_dir)
        .with_context(|| format!("failed to create directory {}", db_dir.display()))?;

    let (overlay_res, tree_res, skilltree_parse_ms, lua_res, lua_dump_ms) =
        std::thread::scope(|s| {
            let prep_handle = s.spawn(|| {
                let overlay_res = OverlayFile::load_and_validate(&overlay_path);
                (overlay_res, timed_ms(|| load_skilltree(paths)))
            });
            let (lua_res, lua_dump_ms) = timed_ms(|| run_lua_gamedata_dump(paths, db_dir));
            let (overlay_res, (tree_res, skilltree_parse_ms)) = prep_handle
                .join()
                .unwrap_or_else(|_| panic!("ingest skilltree/overlay prep thread panicked"));
            (
                overlay_res,
                tree_res,
                skilltree_parse_ms,
                lua_res,
                lua_dump_ms,
            )
        });

    let (overlay_file, overlay_sha256) = overlay_res?;
    let mut dump = lua_res?;
    let (skilltree, data_json_sha256) = tree_res?;

    let sqlite_start = Instant::now();
    let tmp_db = TempFile::new(db_dir, ".poe2.db.tmp");
    let ingested_at = utc_now_iso8601();
    let mut db = IndexDb::create_fresh_for_ingest(&tmp_db.0)?;
    let mut tally = IngestTally::default();

    let rel_overlay = overlay_path
        .strip_prefix(&paths.root)
        .unwrap_or(&overlay_path)
        .display()
        .to_string();
    let renamed_bases_json = serde_json::to_string(&dump.renamed_bases)?;

    let tx = db.connection_mut().transaction()?;
    for (key, value) in [
        ("schema_version", SCHEMA_VERSION),
        ("pob2_rev", &lock.pob2.rev),
        ("skilltree_rev", &lock.skilltree.rev),
        ("luajit_rev", &lock.luajit.rev),
        ("luautf8_rev", &lock.luautf8.rev),
        ("tree_version", &dump.meta.tree_version),
        ("pob2_version", &dump.meta.pob2_version),
        ("luajit_version", &dump.meta.luajit_version),
        ("overlay_path", &rel_overlay),
        ("overlay_sha256", &overlay_sha256),
        ("data_json_sha256", &data_json_sha256),
        ("renamed_bases_json", &renamed_bases_json),
        ("ingested_at", &ingested_at),
    ] {
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            [key, value],
        )?;
    }
    let mut inserter = TableInserter::new(&tx, &mut tally)?;
    inserter.insert_gems(&dump.gems)?;
    inserter.insert_skills(&dump.skills)?;
    inserter.insert_uniques(&dump.uniques)?;
    inserter.insert_bases(&dump.bases)?;
    inserter.insert_mods(&dump.mods)?;
    inserter.insert_quest_rewards(&dump.quest_rewards)?;
    inserter.insert_config_options(&dump.config_options)?;
    inserter.insert_inventory_slots(&dump.inventory_slots)?;
    inserter.insert_world_areas(&mut dump.world_areas)?;
    insert_skilltree(&tx, skilltree, &dump.tree, &mut inserter)?;
    let overlay = apply_overlay(
        &tx,
        &overlay_file,
        &rel_overlay,
        &overlay_sha256,
        &mut inserter,
    )?;
    drop(inserter);
    tx.commit()?;

    let entities_total: usize = tally.entities_by_kind.values().sum();
    let mut coverage_by_status = CoverageStatusCounts::default();
    for counts in tally.coverage_by_kind.values() {
        coverage_by_status += counts;
    }

    db.finalize_for_rename(false)?;
    fs::rename(&tmp_db.0, &db_path).with_context(|| {
        format!(
            "failed to atomically rename {} -> {}",
            tmp_db.0.display(),
            db_path.display()
        )
    })?;

    let sqlite_build_ms = sqlite_start.elapsed().as_millis() as u64;
    let total_ms = total_start.elapsed().as_millis() as u64;

    let kind_count = |k: &str| tally.entities_by_kind.get(k).copied().unwrap_or(0);
    Ok(IngestReport {
        db_path: db_path.display().to_string(),
        schema_version: SCHEMA_VERSION.to_string(),
        ingested_at,
        timings_ms: IngestTimings {
            lua_dump_ms,
            skilltree_parse_ms,
            sqlite_build_ms,
            total_ms,
        },
        upstream: IngestUpstreamMeta {
            pob2_rev: lock.pob2.rev,
            skilltree_rev: lock.skilltree.rev,
            luajit_rev: lock.luajit.rev,
            luautf8_rev: lock.luautf8.rev,
            tree_version: dump.meta.tree_version,
            pob2_version: dump.meta.pob2_version,
            luajit_version: dump.meta.luajit_version,
            data_json_sha256,
            mod_cache_entries: dump.meta.mod_cache_entries,
        },
        overlay,
        counts: IngestCounts {
            entities_total,
            gems: kind_count("gem"),
            supports: kind_count("support"),
            skills: kind_count("skill"),
            uniques: kind_count("unique"),
            bases: kind_count("base"),
            mods: kind_count("mod"),
            quest_rewards: kind_count("quest_reward"),
            config_options: kind_count("config_option"),
            inventory_slots: kind_count("inventory_slot"),
            world_areas: kind_count("world_area"),
            entities_by_kind: tally.entities_by_kind,
            passives: tally.passives,
            passive_edges: tally.passive_edges,
            playable_classes: tally.playable_classes,
            ascendancies: tally.ascendancies,
            mods_by_category: tally.mods_by_category,
            coverage_total: coverage_by_status.total(),
            coverage_by_status,
            coverage_by_kind: tally.coverage_by_kind,
            fts_rows: entities_total,
        },
    })
}

fn run_lua_gamedata_dump(paths: &WorkspacePaths, temp_dir: &Path) -> Result<LuaGamedataDump> {
    let luajit = paths.luajit_bin();
    let script = dump_script_path(paths);
    let pob_src = paths.pob2_src_dir();
    let lua_cpath = format!("{}/?.so;;", paths.luautf8_lib_dir().display());

    let tmp_json = TempFile::new(temp_dir, ".dump_gamedata");

    let output = Command::new(&luajit)
        .arg(&script)
        .arg(&tmp_json.0)
        .current_dir(&pob_src)
        .env(
            "LUA_PATH",
            "../runtime/lua/?.lua;../runtime/lua/?/init.lua;;",
        )
        .env("LUA_CPATH", lua_cpath)
        .env_remove("REGENERATE_MOD_CACHE")
        .env_remove("CI")
        .output()
        .with_context(|| format!("failed to execute {}", luajit.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "lua/dump_gamedata.lua exited with status {}: {}",
            output.status,
            stderr.trim()
        );
    }

    let bytes = fs::read(&tmp_json.0)
        .with_context(|| format!("failed to read Lua gamedata dump {}", tmp_json.0.display()))?;
    serde_json::from_slice(&bytes).context("failed to deserialize Lua gamedata JSON dump")
}
