use std::path::Path;
use std::time::Duration;

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::config::WorkspacePaths;

use super::{
    ConfigValue, DeltaOverride, DeltaRequestOptions, DeltaSwapGem, EvalRequestOptions, MutateOp,
    OutputScalar, PobSupervisor, WorkerError,
};

fn workspace_paths() -> WorkspacePaths {
    WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("discover workspace root")
}

fn load_shadow_xml(paths: &WorkspacePaths) -> (BuildSpec, MilestoneContext, String) {
    let spec_path = paths
        .root
        .join("tests/fixtures/regress/shadow_infiltrator_endgame.toml");
    let spec = BuildSpec::from_file(&spec_path).expect("load shadow fixture spec");
    let ctx = MilestoneContext::for_milestone("endgame").expect("endgame milestone");
    let xml = buildspec_to_xml(&spec, &ctx).expect("render shadow XML");
    (spec, ctx, xml)
}

#[test]
fn output_scalar_and_config_value_visitors_handle_edge_cases() {
    assert_eq!(
        serde_json::from_str::<OutputScalar>("true").unwrap(),
        OutputScalar::Bool(true)
    );
    assert_eq!(
        serde_json::from_str::<OutputScalar>("false").unwrap(),
        OutputScalar::Bool(false)
    );
    assert_eq!(
        serde_json::from_str::<OutputScalar>("-42").unwrap(),
        OutputScalar::Number(-42.0)
    );
    assert_eq!(
        serde_json::from_str::<OutputScalar>("9007199254740992").unwrap(),
        OutputScalar::Number(9007199254740992.0)
    );
    assert_eq!(
        serde_json::from_str::<OutputScalar>("3.5").unwrap(),
        OutputScalar::Number(3.5)
    );
    assert_eq!(
        serde_json::from_str::<OutputScalar>("\"a\\\"b\\nc\"").unwrap(),
        OutputScalar::String("a\"b\nc".to_string())
    );
    assert!(serde_json::from_str::<OutputScalar>("null").is_err());
    assert!(serde_json::from_str::<OutputScalar>("[1,2]").is_err());
    assert!(serde_json::from_str::<OutputScalar>("{\"a\":1}").is_err());

    assert_eq!(
        serde_json::from_str::<ConfigValue>("true").unwrap(),
        ConfigValue::Bool(true)
    );
    assert_eq!(
        serde_json::from_str::<ConfigValue>("-60").unwrap(),
        ConfigValue::Number(-60.0)
    );
    assert_eq!(
        serde_json::from_str::<ConfigValue>("1.25").unwrap(),
        ConfigValue::Number(1.25)
    );
    assert_eq!(
        serde_json::from_str::<ConfigValue>("\"Pinnacle\"").unwrap(),
        ConfigValue::String("Pinnacle".to_string())
    );
    assert!(serde_json::from_str::<ConfigValue>("null").is_err());
    assert!(serde_json::from_str::<ConfigValue>("[]").is_err());
    assert!(serde_json::from_str::<ConfigValue>("{}").is_err());
}

#[test]
fn ensure_loaded_xml_caching_and_invalidation_semantics() {
    let paths = workspace_paths();
    let (base_spec, ctx, base_xml) = load_shadow_xml(&paths);

    let mut sup =
        PobSupervisor::spawn_background(paths, Duration::from_secs(30), Duration::from_secs(30));
    let boot = sup.ensure_ready().expect("background boot ready");
    assert_eq!(boot.hello.event, "hello");

    let first = sup.ensure_loaded_xml(&base_xml).expect("initial load");
    let hit = sup.ensure_loaded_xml(&base_xml).expect("cached hit");
    assert_eq!(hit.state_id, first.state_id);

    let forced = sup.load_xml(&base_xml).expect("forced reload");
    assert!(forced.state_id > first.state_id);

    let hit_after_force = sup
        .ensure_loaded_xml(&base_xml)
        .expect("cached hit after forced reload");
    assert_eq!(hit_after_force.state_id, forced.state_id);

    let mutated = sup
        .mutate(MutateOp::SetConfig {
            name: "enemyIsBoss".to_string(),
            value: Some(ConfigValue::String("None".to_string())),
        })
        .expect("mutate SetConfig");
    assert!(mutated.state_id > forced.state_id);

    let mutated_again = sup
        .mutate(MutateOp::SetConfig {
            name: "enemyIsBoss".to_string(),
            value: Some(ConfigValue::String("Pinnacle".to_string())),
        })
        .expect("second SetConfig compacted");
    assert_eq!(sup.committed_mutations().len(), 1);
    assert!(mutated_again.state_id > mutated.state_id);

    let after_mutate = sup
        .ensure_loaded_xml(&base_xml)
        .expect("reload after mutate invalidated cache");
    assert!(after_mutate.state_id > mutated_again.state_id);

    let mut bad_spec = base_spec;
    bad_spec.tree.nodes.push(26725);
    let bad_xml = buildspec_to_xml(&bad_spec, &ctx).expect("render bad XML");
    let err = sup
        .ensure_loaded_xml(&bad_xml)
        .expect_err("disconnected node must mismatch");
    assert!(matches!(err, WorkerError::AppliedStateMismatch { .. }));

    let err_again = sup
        .ensure_loaded_xml(&bad_xml)
        .expect_err("mismatched XML must never be cached");
    assert!(matches!(
        err_again,
        WorkerError::AppliedStateMismatch { .. }
    ));

    sup.shutdown().expect("clean shutdown");
}

#[test]
fn delta_enemy_is_boss_swap_gem_and_projection_restore_cleanly() {
    let paths = workspace_paths();
    let (_, _, base_xml) = load_shadow_xml(&paths);

    let mut sup = PobSupervisor::with_defaults(paths).expect("spawn supervisor");
    sup.load_xml(&base_xml).expect("load shadow XML");
    let base_eval = sup.eval(None, None).expect("baseline eval");
    let base_dps = base_eval
        .get_f64("CombinedDPS")
        .expect("baseline CombinedDPS");
    let base_life = base_eval.get_f64("Life").expect("baseline Life");

    let boss_results = sup
        .delta(&[
            DeltaOverride {
                enemy_is_boss: Some("None".to_string()),
                ..Default::default()
            },
            DeltaOverride {
                enemy_is_boss: Some("Pinnacle".to_string()),
                ..Default::default()
            },
        ])
        .expect("enemy_is_boss delta");
    let none_dps = boss_results[0].get_f64("CombinedDPS").expect("None DPS");
    let pinnacle_dps = boss_results[1]
        .get_f64("CombinedDPS")
        .expect("Pinnacle DPS");
    assert!(
        none_dps > pinnacle_dps,
        "expected enemyIsBoss=None DPS ({none_dps}) > Pinnacle DPS ({pinnacle_dps})"
    );
    assert!(
        (pinnacle_dps - base_dps).abs() <= base_dps.abs() * 1e-6,
        "expected Pinnacle delta ({pinnacle_dps}) to match baseline ({base_dps})"
    );

    let swap_results = sup
        .delta(&[
            DeltaOverride {
                swap_gem: Some(DeltaSwapGem {
                    group_index: 1,
                    gem_index: 5,
                    gem_id: Some("Metadata/Items/Gem/SupportGemConsideredCasting".to_string()),
                    ..Default::default()
                }),
                include_swap_gem_coverage: Some(true),
                include_requirement_warnings: Some(true),
                ..Default::default()
            },
            DeltaOverride {
                swap_gem: Some(DeltaSwapGem {
                    group_index: 1,
                    gem_index: 5,
                    gem_id: Some("Metadata/Items/Gem/SupportGemAcrimony".to_string()),
                    ..Default::default()
                }),
                include_swap_gem_coverage: Some(true),
                ..Default::default()
            },
            DeltaOverride {
                swap_gem: Some(DeltaSwapGem {
                    group_index: 1,
                    gem_index: 2,
                    gem_id: None,
                    ..Default::default()
                }),
                include_requirement_warnings: Some(true),
                ..Default::default()
            },
        ])
        .expect("swap_gem delta");
    let added_dps = swap_results[0]
        .get_f64("CombinedDPS")
        .expect("added gem DPS");
    let removed_dps = swap_results[2]
        .get_f64("CombinedDPS")
        .expect("removed gem DPS");
    assert!(
        added_dps > base_dps,
        "adding Considered Casting should raise DPS ({added_dps} > {base_dps})"
    );
    assert!(
        removed_dps < base_dps,
        "removing Controlled Destruction should lower DPS ({removed_dps} < {base_dps})"
    );
    assert!(swap_results[0].swap_gem_coverage.is_none());
    let cov = swap_results[1]
        .swap_gem_coverage
        .as_ref()
        .expect("partial support gem must report swap_gem_coverage");
    assert_eq!(cov.group_index, 1);
    assert_eq!(cov.gem_index, 5);
    assert!(cov.is_support);
    assert!(!cov.unsupported_lines.is_empty());
    assert!(swap_results[0].requirement_warnings.is_some());
    assert!(swap_results[2].requirement_warnings.is_some());

    let projected = sup
        .delta_with_options(
            &[DeltaOverride {
                enemy_is_boss: Some("None".to_string()),
                ..Default::default()
            }],
            &DeltaRequestOptions {
                output_keys: Some(&["CombinedDPS", "Life"]),
                include_skill_dps: Some(false),
                include_minion_outputs: Some(false),
                include_requirement_warnings: Some(true),
            },
        )
        .expect("projected delta");
    let proj = &projected[0];
    assert_eq!(proj.outputs.len(), 2);
    assert!(proj.outputs.contains_key("CombinedDPS"));
    assert!(proj.outputs.contains_key("Life"));
    assert!(proj.skill_dps.is_empty());
    assert!(proj.minion_outputs.is_none());
    assert!(proj.requirement_warnings.is_some());
    assert_eq!(proj.get_f64("CombinedDPS"), Some(none_dps));
    assert_eq!(proj.get_f64("Life"), Some(base_life));

    let thin_eval = sup
        .eval_with_options(
            None,
            None,
            &EvalRequestOptions {
                include_coverage: Some(false),
                include_warnings: Some(false),
                output_keys: Some(&["Life"]),
                include_skill_dps: Some(false),
                include_minion_outputs: Some(false),
            },
        )
        .expect("projected eval");
    assert_eq!(thin_eval.outputs.len(), 1);
    assert_eq!(thin_eval.get_f64("Life"), Some(base_life));
    assert!(thin_eval.warnings.is_empty());
    assert_eq!(thin_eval.coverage.total_passives, 0);

    let post_eval = sup.eval(None, None).expect("post-delta parity eval");
    assert_eq!(post_eval.outputs, base_eval.outputs);
    assert_eq!(post_eval.skill_dps, base_eval.skill_dps);
    assert_eq!(post_eval.warnings, base_eval.warnings);

    let acrimony = |enabled| DeltaOverride {
        swap_gem: Some(DeltaSwapGem {
            group_index: 1,
            gem_index: 5,
            gem_id: Some("Metadata/Items/Gem/SupportGemAcrimony".to_string()),
            quality: Some(1),
            enabled: Some(enabled),
            ..Default::default()
        }),
        include_swap_gem_coverage: Some(true),
        include_requirement_warnings: Some(enabled),
        ..Default::default()
    };
    let toggled = sup
        .delta_with_options(
            &[acrimony(false), acrimony(true)],
            &DeltaRequestOptions {
                include_requirement_warnings: Some(true),
                ..Default::default()
            },
        )
        .expect("disabled then enabled swap_gem");
    assert!(toggled[0].swap_gem_coverage.is_none());
    assert!(
        toggled[1].swap_gem_coverage.is_some(),
        "a disabled gem must not hide the enabled gem's coverage gaps"
    );
    assert!(
        toggled[0].requirement_warnings.is_none() && toggled[1].requirement_warnings.is_some(),
        "an override's include_requirement_warnings must win over the request's"
    );

    sup.mutate(MutateOp::SetConfig {
        name: "enemyIsBoss".to_string(),
        value: Some(ConfigValue::String("Pinnacle".to_string())),
    })
    .expect("mutate enemyIsBoss");
    let boss_none = DeltaOverride {
        enemy_is_boss: Some("None".to_string()),
        ..Default::default()
    };
    let after_mutate = sup
        .delta(&[DeltaOverride::default(), boss_none])
        .expect("enemy_is_boss delta after mutate");
    assert!(
        after_mutate[0].get_f64("CombinedDPS") < after_mutate[1].get_f64("CombinedDPS"),
        "enemy_is_boss=None must still apply after a mutate"
    );

    sup.shutdown().expect("clean shutdown");
}
