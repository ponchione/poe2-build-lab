use std::fs;
use std::path::Path;
use std::time::Duration;

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::config::WorkspacePaths;
use crate::pob::PobSupervisor;

use super::{
    ItemEvalOptions, ItemEvalSession, evaluate_item_with_session, evaluate_item_with_supervisor,
    read_item_from_file,
};

#[test]
fn item_eval_session_caches_baselines_and_invalidates_on_edit_or_worker_change() {
    let paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("workspace paths");
    let fixtures = paths.root.join("tests").join("fixtures");
    let tmp = tempfile::tempdir().expect("tempdir");
    let spec_path = tmp.path().join("shadow.toml");
    let orig_toml = fs::read_to_string(fixtures.join("regress/shadow_infiltrator_endgame.toml"))
        .expect("read shadow fixture");
    fs::write(&spec_path, &orig_toml).expect("write temp spec");

    let (helmet_raw, helmet_src) =
        read_item_from_file(&fixtures.join("items/rare_helmet_upgrade.txt")).expect("helmet");
    let (ring_raw, ring_src) =
        read_item_from_file(&fixtures.join("items/rare_ring_clipboard.txt")).expect("ring");

    let mut sup = PobSupervisor::new(
        paths.clone(),
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("boot supervisor");
    let mut session = ItemEvalSession::new();
    let spec_str = spec_path.display().to_string();
    let opts = ItemEvalOptions::default();

    let rep1 = evaluate_item_with_session(
        &paths,
        &mut sup,
        &mut session,
        &spec_str,
        &helmet_raw,
        helmet_src,
        &opts,
    )
    .expect("first session eval");
    let hash1 = session.cached_xml_hash().expect("xml hash cached");
    let state1 = session.cached_state_id().expect("state id cached");
    assert_eq!(
        session.cached_baseline_count(),
        rep1.active_weapon_sets.len()
    );

    let rep2 = evaluate_item_with_session(
        &paths,
        &mut sup,
        &mut session,
        &spec_str,
        &ring_raw,
        ring_src.clone(),
        &opts,
    )
    .expect("second session eval");
    assert_eq!(session.cached_xml_hash(), Some(hash1));
    assert_eq!(session.cached_state_id(), Some(state1));

    let direct_ring = evaluate_item_with_supervisor(
        &paths,
        &mut sup,
        &spec_str,
        &ring_raw,
        ring_src.clone(),
        &opts,
    )
    .expect("direct ring eval");
    assert_eq!(rep2.weapon_sets, direct_ring.weapon_sets);
    assert_eq!(
        rep2.alternate_slot_comparisons,
        direct_ring.alternate_slot_comparisons
    );

    let mut edited_spec = BuildSpec::from_toml_str(&orig_toml).expect("parse spec");
    edited_spec.character.level = edited_spec.character.level.saturating_sub(1);
    let edited_toml = edited_spec.to_toml_string().expect("serialize edited spec");
    fs::write(&spec_path, &edited_toml).expect("overwrite edited spec");

    let _ = evaluate_item_with_session(
        &paths,
        &mut sup,
        &mut session,
        &spec_str,
        &ring_raw,
        ring_src.clone(),
        &opts,
    )
    .expect("eval after spec edit");
    let hash_after_edit = session.cached_xml_hash().expect("updated xml hash");
    let state_after_edit = session.cached_state_id().expect("updated state id");
    assert_ne!(hash_after_edit, hash1);
    assert_ne!(state_after_edit, state1);

    let orig_spec = BuildSpec::from_toml_str(&orig_toml).expect("parse orig spec");
    let ctx = MilestoneContext::resolve_for_workspace(&orig_spec.meta.milestone, Some(&paths))
        .expect("milestone ctx");
    let orig_xml = buildspec_to_xml(&orig_spec, &ctx).expect("render orig xml");
    sup.load_xml(&orig_xml)
        .expect("load different build externally");
    assert_ne!(sup.current_state_id(), Some(state_after_edit));

    let _ = evaluate_item_with_session(
        &paths,
        &mut sup,
        &mut session,
        &spec_str,
        &ring_raw,
        ring_src,
        &opts,
    )
    .expect("eval after external worker load");
    assert_ne!(session.cached_state_id(), Some(state_after_edit));
    assert_eq!(session.cached_xml_hash(), Some(hash_after_edit));

    let _ = sup.shutdown();
}
