use std::fs;
use std::path::Path;
use std::time::Duration;

use crate::config::WorkspacePaths;
use crate::db::{ExportIndex, IndexDb, default_db_path};
use crate::guardrails::{
    GuardrailsFile, MilestonesFile, OutputKeyRegistry, StarterGearProfileFile,
};
use crate::pob::PobSupervisor;
use crate::tree::PassiveGraph;

use super::{ExportOptions, ExportResources, StagingMode, run_export, run_export_with_resources};

#[test]
fn run_export_with_resources_matches_run_export_across_staging_modes() {
    let paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("workspace paths");
    let db_path = default_db_path(&paths);
    if !db_path.is_file() {
        return;
    }

    let spec = paths
        .root
        .join("tests/fixtures/regress/shadow_infiltrator_endgame.toml")
        .display()
        .to_string();
    let db = IndexDb::open_readonly(&db_path).expect("open db");
    let index = ExportIndex::load(&db).expect("load export index");
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load graph");
    let keys = OutputKeyRegistry::load_from_workspace(&paths).expect("load output keys");
    let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");
    let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails");
    let starter_profile =
        StarterGearProfileFile::load_from_workspace(&paths).expect("load starter profiles");
    let mut sup = PobSupervisor::new(
        paths.clone(),
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("boot supervisor");
    let resources = ExportResources {
        db: &db,
        index: &index,
        graph: &graph,
        keys: &keys,
        milestones: &milestones,
        guardrails: &guardrails,
        starter_profile: &starter_profile,
    };

    for mode in [StagingMode::PerMilestone, StagingMode::UnifiedLevelInterval] {
        let dir_a = tempfile::tempdir().expect("tempdir a");
        let dir_b = tempfile::tempdir().expect("tempdir b");

        let opts_a = ExportOptions {
            out_dir: Some(dir_a.path().to_path_buf()),
            staging_mode: mode,
            ..Default::default()
        };
        let opts_b = ExportOptions {
            out_dir: Some(dir_b.path().to_path_buf()),
            staging_mode: mode,
            ..Default::default()
        };

        let rep_a = run_export(&paths, &spec, &opts_a).expect("run_export");
        let rep_b = run_export_with_resources(&paths, &spec, &opts_b, false, &resources, &mut sup)
            .expect("resources");

        assert_eq!(rep_a.share_code, rep_b.share_code);
        assert_eq!(rep_a.warnings, rep_b.warnings);
        assert_eq!(rep_a.staged_files.len(), rep_b.staged_files.len());
        for (fa, fb) in rep_a.staged_files.iter().zip(&rep_b.staged_files) {
            assert_eq!(fa.filename, fb.filename);
            assert_eq!(fa.milestone, fb.milestone);
            assert_eq!(fa.level, fb.level);
            assert_eq!(fa.source, fb.source);
            assert_eq!(fa.tree_legal, fb.tree_legal);
            assert_eq!(fa.passives_count, fb.passives_count);
            assert_eq!(fa.skills_count, fb.skills_count);
            assert_eq!(fa.inventory_slots_count, fb.inventory_slots_count);
            assert_eq!(fa.spirit_disabled, fb.spirit_disabled);
            let bytes_a = fs::read_to_string(&fa.path).expect("read artifact a");
            let bytes_b = fs::read_to_string(&fb.path).expect("read artifact b");
            assert_eq!(bytes_a, bytes_b);
        }
    }
    let _ = sup.shutdown();
}
