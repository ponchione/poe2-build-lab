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
use rusqlite::params;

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
pub use overlay::{OverlayCoverageLine, OverlayEntity, OverlayFile};
pub(crate) use overlay_enrich::{extract_overlay_unique_lines_from_raw, strip_leading_pob_tags};
pub use pob_tree::{PobTreeJson, parse_granted_passive_points_from_stats, pob2_tree_json_path};
pub use types::{
    IngestCounts, IngestOptions, IngestReport, IngestTimings, IngestUpstreamMeta, OverlaySummary,
    PassiveCounts,
};
pub use util::{clean_skilltree_stat_text, fold_diacritics_lower, sha256_hex};

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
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

    let data_json_path = skilltree_data_path(paths);
    let pob_tree_path = pob2_tree_json_path(paths);
    let (overlay_res, tree_res, lua_res) = std::thread::scope(|s| {
        let prep_handle = s.spawn(|| {
            let overlay_res = OverlayFile::load_and_validate(&overlay_path);
            let tree_start = Instant::now();
            let tree_res: Result<(String, SkilltreeExport, u64)> = (|| {
                let data_json_bytes = fs::read(&data_json_path)
                    .with_context(|| format!("failed to read {}", data_json_path.display()))?;
                let data_json_sha256 = sha256_hex(&data_json_bytes);
                let mut skilltree: SkilltreeExport = serde_json::from_slice(&data_json_bytes)
                    .with_context(|| format!("failed to parse {}", data_json_path.display()))?;
                if pob_tree_path.is_file() {
                    let pob_tree = PobTreeJson::load(&pob_tree_path)?;
                    pob_tree::reconcile_skilltree_export(&mut skilltree, &pob_tree);
                }
                let skilltree_parse_ms = tree_start.elapsed().as_millis() as u64;
                Ok((data_json_sha256, skilltree, skilltree_parse_ms))
            })();
            (overlay_res, tree_res)
        });

        let lua_start = Instant::now();
        let lua_res = run_lua_gamedata_dump(paths, db_dir)
            .map(|dump| (dump, lua_start.elapsed().as_millis() as u64));

        let (overlay_res, tree_res) = prep_handle
            .join()
            .unwrap_or_else(|_| panic!("ingest skilltree/overlay prep thread panicked"));
        (overlay_res, tree_res, lua_res)
    });

    let (overlay_file, overlay_sha256) = overlay_res?;
    let (dump, lua_dump_ms) = lua_res?;
    let (data_json_sha256, skilltree, skilltree_parse_ms) = tree_res?;

    let sqlite_start = Instant::now();
    let unique_suffix = format!(
        "{}.{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let tmp_db_path = db_dir.join(format!(".poe2.db.tmp.{unique_suffix}"));
    let mut tmp_guard = TempFileGuard::new(tmp_db_path.clone());

    let ingested_at = utc_now_iso8601();
    let mut db = IndexDb::create_fresh_for_ingest(&tmp_db_path)?;
    let mut tally = IngestTally::default();

    let (passive_counts, playable_classes, ascendancy_count, mods_by_category, overlay_summary) = {
        let tx = db.connection_mut().transaction()?;

        let rel_overlay = overlay_path
            .strip_prefix(&paths.root)
            .unwrap_or(&overlay_path)
            .display()
            .to_string();
        let renamed_bases_json = serde_json::to_string(&dump.renamed_bases)?;
        let meta_entries = [
            ("schema_version", SCHEMA_VERSION),
            ("pob2_rev", lock.pob2.rev.as_str()),
            ("skilltree_rev", lock.skilltree.rev.as_str()),
            ("luajit_rev", lock.luajit.rev.as_str()),
            ("luautf8_rev", lock.luautf8.rev.as_str()),
            ("tree_version", dump.meta.tree_version.as_str()),
            ("pob2_version", dump.meta.pob2_version.as_str()),
            ("luajit_version", dump.meta.luajit_version.as_str()),
            ("overlay_path", rel_overlay.as_str()),
            ("overlay_sha256", overlay_sha256.as_str()),
            ("data_json_sha256", data_json_sha256.as_str()),
            ("renamed_bases_json", renamed_bases_json.as_str()),
            ("ingested_at", ingested_at.as_str()),
        ];
        {
            let mut meta_stmt = tx.prepare("INSERT INTO meta (key, value) VALUES (?1, ?2)")?;
            for (k, v) in meta_entries {
                meta_stmt.execute(params![k, v])?;
            }
        }

        let mods_by_category = {
            let mut inserter = TableInserter::new(&tx, &mut tally)?;
            inserter.insert_gems(&dump.gems)?;
            inserter.insert_skills(&dump.skills)?;
            inserter.insert_uniques(&dump.uniques)?;
            inserter.insert_bases(&dump.bases)?;
            let mods_by_category = inserter.insert_mods(&dump.mods)?;
            inserter.insert_quest_rewards(&dump.quest_rewards)?;
            inserter.insert_config_options(&dump.config_options)?;
            inserter.insert_inventory_slots(&dump.inventory_slots)?;
            inserter.insert_world_areas(&dump.world_areas)?;
            mods_by_category
        };

        let (passive_counts, playable_classes, ascendancy_count) =
            insert_skilltree(&tx, skilltree, &dump.tree, &mut tally)?;

        let overlay_summary = apply_overlay(
            &tx,
            &overlay_file,
            &rel_overlay,
            &overlay_sha256,
            &mut tally,
        )?;

        tx.commit()?;
        (
            passive_counts,
            playable_classes,
            ascendancy_count,
            mods_by_category,
            overlay_summary,
        )
    };

    let entities_by_kind = tally.entities_by_kind;
    let entities_total: usize = entities_by_kind.values().sum();
    let passive_edges = tally.passive_edges;
    let coverage_by_kind = tally.coverage_by_kind;
    let mut coverage_by_status = CoverageStatusCounts::default();
    for counts in coverage_by_kind.values() {
        coverage_by_status.full += counts.full;
        coverage_by_status.partial += counts.partial;
        coverage_by_status.none += counts.none;
    }
    let coverage_total = coverage_by_status.total();
    let fts_rows = tally.fts_rows;

    db.finalize_for_rename_with_backfill(false)?;
    fs::rename(&tmp_db_path, &db_path).with_context(|| {
        format!(
            "failed to atomically rename {} -> {}",
            tmp_db_path.display(),
            db_path.display()
        )
    })?;
    tmp_guard.disarm();

    let sqlite_build_ms = sqlite_start.elapsed().as_millis() as u64;
    let total_ms = total_start.elapsed().as_millis() as u64;

    let gems_count = entities_by_kind.get("gem").copied().unwrap_or(0);
    let supports_count = entities_by_kind.get("support").copied().unwrap_or(0);
    let skills_count = entities_by_kind.get("skill").copied().unwrap_or(0);
    let uniques_count = entities_by_kind.get("unique").copied().unwrap_or(0);
    let bases_count = entities_by_kind.get("base").copied().unwrap_or(0);
    let mods_count = entities_by_kind.get("mod").copied().unwrap_or(0);
    let quest_rewards_count = entities_by_kind.get("quest_reward").copied().unwrap_or(0);
    let config_options_count = entities_by_kind.get("config_option").copied().unwrap_or(0);
    let inventory_slots_count = entities_by_kind.get("inventory_slot").copied().unwrap_or(0);
    let world_areas_count = entities_by_kind.get("world_area").copied().unwrap_or(0);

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
        overlay: overlay_summary,
        counts: IngestCounts {
            entities_total,
            entities_by_kind,
            passives: passive_counts,
            passive_edges,
            playable_classes,
            ascendancies: ascendancy_count,
            gems: gems_count,
            supports: supports_count,
            skills: skills_count,
            uniques: uniques_count,
            bases: bases_count,
            mods: mods_count,
            mods_by_category,
            quest_rewards: quest_rewards_count,
            config_options: config_options_count,
            inventory_slots: inventory_slots_count,
            world_areas: world_areas_count,
            coverage_total,
            coverage_by_status,
            coverage_by_kind,
            fts_rows,
        },
    })
}

fn run_lua_gamedata_dump(paths: &WorkspacePaths, temp_dir: &Path) -> Result<LuaGamedataDump> {
    let luajit = paths.luajit_bin();
    let script = dump_script_path(paths);
    let pob_src = paths.pob2_src_dir();
    let lua_cpath = format!("{}/?.so;;", paths.luautf8_lib_dir().display());

    let tmp_json = temp_dir.join(format!(
        ".dump_gamedata.{}.{}.json",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let _guard = TempFileGuard::new(tmp_json.clone());

    let output = Command::new(&luajit)
        .arg(&script)
        .arg(&tmp_json)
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

    let bytes = fs::read(&tmp_json)
        .with_context(|| format!("failed to read Lua gamedata dump {}", tmp_json.display()))?;
    serde_json::from_slice(&bytes).context("failed to deserialize Lua gamedata JSON dump")
}
