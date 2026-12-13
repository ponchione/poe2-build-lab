use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use poe2lab::buildspec::{CLASSES_1_0, buildspec_to_xml, encode_share_code, load_buildspec_input};
use poe2lab::character::{
    CharacterListReport, CharacterShowReport, CreateCharacterOptions, TargetResolutionSource,
    UpdateCharacterOptions, archive_character, character_dir, create_character,
    get_active_character, list_characters, load_character, resolve_spec_target,
    set_active_character, update_character, validate_slug,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::eval::{EvalOptions, evaluate_with_supervisor};
use poe2lab::mcp::{ERR_INVALID_PARAMS, McpServer, McpServerConfig};
use poe2lab::pob::PobSupervisor;
use poe2lab::tree::{PassiveGraph, check_tree};
use serde_json::{Value as JsonValue, json};
use tempfile::{TempDir, tempdir};

fn repo_paths() -> WorkspacePaths {
    WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("discover workspace paths")
}

fn fixture_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(rel)
}

fn poe2lab_bin() -> &'static str {
    env!("CARGO_BIN_EXE_poe2lab")
}

fn create_temp_workspace() -> (TempDir, WorkspacePaths) {
    let real = repo_paths();
    let dir = tempdir().expect("tempdir");
    let root = dir.path();

    fs::copy(real.root.join("vendor.lock"), root.join("vendor.lock")).expect("copy vendor.lock");
    for name in ["vendor", ".runtime", "lua", "profiles", "data", "tests"] {
        let src = real.root.join(name);
        if src.exists() {
            std::os::unix::fs::symlink(&src, root.join(name))
                .unwrap_or_else(|e| panic!("symlink {name}: {e}"));
        }
    }
    let ws = WorkspacePaths::discover(Some(root)).expect("discover temp workspace");
    (dir, ws)
}

fn run_cli_json_with_env(
    root: &Path,
    args: &[&str],
    envs: &[(&str, Option<&str>)],
    allow_nonzero: bool,
) -> JsonValue {
    let mut cmd = Command::new(poe2lab_bin());
    cmd.arg("--root").arg(root).arg("--json").args(args);
    cmd.env_remove("POE2LAB_CHAR");
    for &(k, v) in envs {
        match v {
            Some(val) => {
                cmd.env(k, val);
            }
            None => {
                cmd.env_remove(k);
            }
        }
    }
    let out = cmd.output().expect("run poe2lab CLI");
    if !allow_nonzero && !out.status.success() {
        panic!(
            "poe2lab {:?} failed ({}):\nstdout:\n{}\nstderr:\n{}",
            args,
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!(
            "invalid JSON from {:?} ({e}):\nstdout:\n{}\nstderr:\n{}",
            args,
            stdout,
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

#[test]
fn slug_validation_strict_rules() {
    for valid in ["witch-cannon", "shadow_test", "a", "duelist-01", "99_test"] {
        assert_eq!(validate_slug(valid).expect(valid), valid);
    }

    for invalid in [
        "",
        " ",
        ".",
        "..",
        "../evil",
        "a/b",
        "a\\b",
        "Shadow",
        "witch.cannon",
        "witch cannon",
        "con",
        "CON",
        "prn",
        "aux",
        "nul",
        "com1",
        "com9",
        "lpt1",
        "lpt9",
    ] {
        assert!(
            validate_slug(invalid).is_err(),
            "slug '{invalid}' must be rejected"
        );
    }

    let too_long = "a".repeat(129);
    assert!(validate_slug(&too_long).is_err());
}

#[test]
fn bootstrap_all_10_playable_classes_legal_and_eval_passes() {
    let (_tmp, paths) = create_temp_workspace();
    let graph = PassiveGraph::load_from_workspace(&paths).expect("load PassiveGraph");
    let mut sup = PobSupervisor::new(paths.clone(), Duration::from_secs(30), Duration::from_secs(30))
        .expect("spawn PobSupervisor");

    for cls in CLASSES_1_0 {
        let slug = format!("lv1-{}", cls.name.to_ascii_lowercase());
        let profile = create_character(
            &paths,
            CreateCharacterOptions {
                slug: slug.clone(),
                class: Some(cls.name.to_string()),
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("create_character for {} failed: {e}", cls.name));

        assert_eq!(profile.schema_version, 1);
        assert_eq!(profile.class, cls.name);
        assert_eq!(profile.current_level, 1);
        assert_eq!(profile.current_milestone, "act1");

        let spec_path = character_dir(&paths, &slug).unwrap().join("spec.toml");
        assert!(spec_path.is_file());
        let loaded = load_buildspec_input(&spec_path.display().to_string(), None, Some(&paths))
            .expect("load bootstrapped spec");
        assert!(
            loaded.spec.tree.nodes.contains(&cls.start_node_id),
            "bootstrapped spec for {} must allocate start node {}",
            cls.name,
            cls.start_node_id
        );

        let tree_rep = check_tree(&paths, &graph, &spec_path.display().to_string(), None, false)
            .unwrap_or_else(|e| panic!("check-tree for {} failed: {e}", cls.name));
        assert!(
            tree_rep.report.legal,
            "fresh Lv1 {} tree must be legal: {:?}",
            cls.name,
            tree_rep.report.violations
        );

        let eval_rep = evaluate_with_supervisor(
            &paths,
            &mut sup,
            &spec_path.display().to_string(),
            &EvalOptions {
                milestone: Some("act1".to_string()),
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("eval for Lv1 {} failed: {e}", cls.name));
        assert_eq!(eval_rep.character.class_name, cls.name);
        assert_eq!(eval_rep.character.level, 1);
        assert!(eval_rep.get_f64("Life").unwrap_or(0.0) > 0.0);
    }

    let _ = sup.shutdown();
}

#[test]
fn multi_character_crud_import_and_archive() {
    let (_tmp, paths) = create_temp_workspace();
    assert_eq!(get_active_character(&paths).unwrap(), None);

    // 1. First character auto-activates.
    let c1 = create_character(
        &paths,
        CreateCharacterOptions {
            slug: "witch-cannon".to_string(),
            display_name: Some("Witch Cannon".to_string()),
            class: Some("witch".to_string()),
            ascendancy: Some("Infernalist".to_string()),
            tags: vec!["starter".to_string(), "caster".to_string()],
            ..Default::default()
        },
    )
    .expect("create witch-cannon");
    assert_eq!(c1.class, "Witch");
    assert_eq!(c1.ascendancy.as_deref(), Some("Witch1"));
    assert_eq!(
        get_active_character(&paths).unwrap().as_deref(),
        Some("witch-cannon")
    );

    // 2. Second character without --activate does NOT steal active.
    let shadow_fixture = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let c2 = create_character(
        &paths,
        CreateCharacterOptions {
            slug: "shadow-test".to_string(),
            from: Some(shadow_fixture.display().to_string()),
            ..Default::default()
        },
    )
    .expect("import shadow-test from TOML");
    assert_eq!(c2.class, "Shadow");
    assert_eq!(c2.ascendancy.as_deref(), Some("Shadow2"));
    assert_eq!(c2.current_level, 92);
    assert_eq!(c2.current_milestone, "endgame");
    assert_eq!(
        get_active_character(&paths).unwrap().as_deref(),
        Some("witch-cannon")
    );

    // 3. Third character imported from share code + --activate switches active.
    let loaded = load_buildspec_input(&shadow_fixture.display().to_string(), None, Some(&paths))
        .expect("load shadow fixture");
    let xml = buildspec_to_xml(&loaded.spec, &loaded.milestone_context).expect("render XML");
    let share_code = encode_share_code(&xml).expect("encode share code");

    let c3 = create_character(
        &paths,
        CreateCharacterOptions {
            slug: "shadow-code".to_string(),
            from: Some(share_code),
            activate: true,
            ..Default::default()
        },
    )
    .expect("import shadow-code from share code");
    assert_eq!(c3.class, "Shadow");
    assert_eq!(
        get_active_character(&paths).unwrap().as_deref(),
        Some("shadow-code")
    );

    // 4. Update metadata.
    let updated = update_character(
        &paths,
        "witch-cannon",
        UpdateCharacterOptions {
            display_name: Some("Infernal Cannon".to_string()),
            current_level: Some(40),
            current_milestone: Some("act3".to_string()),
            guardrail_profile: Some("relaxed".to_string()),
            notes: Some(Some("Act 3 transition".to_string())),
            ..Default::default()
        },
    )
    .expect("update witch-cannon");
    assert_eq!(updated.display_name, "Infernal Cannon");
    assert_eq!(updated.current_level, 40);
    assert_eq!(updated.current_milestone, "act3");
    assert_eq!(updated.guardrail_profile, "relaxed");
    assert_eq!(updated.notes.as_deref(), Some("Act 3 transition"));

    let reloaded = load_character(&paths, "witch-cannon").expect("reload character");
    assert_eq!(reloaded, updated);

    // 5. Switch active & archive active -> clears .active.
    set_active_character(&paths, "shadow-test").expect("activate shadow-test");
    assert_eq!(
        get_active_character(&paths).unwrap().as_deref(),
        Some("shadow-test")
    );

    archive_character(&paths, "shadow-test", true).expect("archive shadow-test");
    assert_eq!(get_active_character(&paths).unwrap(), None);
    assert!(set_active_character(&paths, "shadow-test").is_err());

    let visible = list_characters(&paths, false).expect("list active chars");
    assert_eq!(visible.len(), 2);
    let all = list_characters(&paths, true).expect("list including archived");
    assert_eq!(all.len(), 3);

    archive_character(&paths, "shadow-test", false).expect("unarchive shadow-test");
    set_active_character(&paths, "shadow-test").expect("re-activate unarchived shadow-test");
    assert_eq!(
        get_active_character(&paths).unwrap().as_deref(),
        Some("shadow-test")
    );
}

#[test]
fn cli_char_management_precedence_and_commands_wiring() {
    let (_tmp, paths) = create_temp_workspace();
    let shadow_fixture = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let duelist_fixture = fixture_path("regress/duelist_maa_triset.toml");
    let helmet_fixture = fixture_path("items/rare_helmet_upgrade.txt");

    // 1. Create two characters via CLI `poe2lab char new`.
    let created_shadow: CharacterShowReport = serde_json::from_value(run_cli_json_with_env(
        &paths.root,
        &[
            "char",
            "new",
            "shadow-main",
            "--from",
            &shadow_fixture.display().to_string(),
            "--name",
            "Shadow Main",
        ],
        &[],
        false,
    ))
    .expect("parse char new shadow-main");
    assert!(created_shadow.active);
    assert_eq!(created_shadow.character.slug, "shadow-main");

    let created_duelist: CharacterShowReport = serde_json::from_value(run_cli_json_with_env(
        &paths.root,
        &[
            "char",
            "new",
            "duelist-alt",
            "--from",
            &duelist_fixture.display().to_string(),
        ],
        &[],
        false,
    ))
    .expect("parse char new duelist-alt");
    assert!(!created_duelist.active);

    // 2. `char list --json`
    let list_rep: CharacterListReport = serde_json::from_value(run_cli_json_with_env(
        &paths.root,
        &["char", "list"],
        &[],
        false,
    ))
    .expect("parse char list");
    assert_eq!(list_rep.active_slug.as_deref(), Some("shadow-main"));
    assert_eq!(list_rep.characters.len(), 2);

    // 3. Precedence: `--char` > `POE2LAB_CHAR` > `builds/.active`, and explicit `<spec>` overrides env/active.
    //    - Default active = shadow-main
    let check_active = run_cli_json_with_env(&paths.root, &["check-tree"], &[], false);
    assert_eq!(check_active["class"], "Shadow");

    //    - POE2LAB_CHAR=duelist-alt overrides builds/.active
    let check_env = run_cli_json_with_env(
        &paths.root,
        &["check-tree"],
        &[("POE2LAB_CHAR", Some("duelist-alt"))],
        false,
    );
    assert_eq!(check_env["class"], "Duelist");

    //    - `--char shadow-main` overrides POE2LAB_CHAR=duelist-alt
    let check_flag = run_cli_json_with_env(
        &paths.root,
        &["check-tree", "--char", "shadow-main"],
        &[("POE2LAB_CHAR", Some("duelist-alt"))],
        false,
    );
    assert_eq!(check_flag["class"], "Shadow");

    //    - Explicit `<spec>` overrides both POE2LAB_CHAR and builds/.active (100% backwards compat)
    let check_explicit = run_cli_json_with_env(
        &paths.root,
        &["check-tree", &shadow_fixture.display().to_string()],
        &[("POE2LAB_CHAR", Some("duelist-alt"))],
        false,
    );
    assert_eq!(check_explicit["class"], "Shadow");

    //    - Direct library helper `resolve_spec_target` when passing explicit input
    let resolved_explicit = resolve_spec_target(
        &paths,
        Some(&duelist_fixture.display().to_string()),
        None,
    )
    .expect("resolve explicit");
    assert_eq!(resolved_explicit.source, TargetResolutionSource::ExplicitInput);
    assert!(resolved_explicit.slug.is_none());

    // 4. Verify wired commands work with `--char` / active fallback:
    //    `eval`, `export`, `item-eval`, `death-log`, `supports`, `sensitivity`, `solve-tree --backbone-only`
    let eval_json = run_cli_json_with_env(&paths.root, &["eval", "--char", "shadow-main"], &[], false);
    assert_eq!(eval_json["character"]["class_name"], "Shadow");

    let export_json = run_cli_json_with_env(&paths.root, &["export", "--char", "shadow-main"], &[], false);
    assert!(
        Path::new(export_json["out_dir"].as_str().unwrap())
            .ends_with(Path::new("builds/shadow-main/export"))
    );

    let item_json = run_cli_json_with_env(
        &paths.root,
        &[
            "item-eval",
            "--char",
            "shadow-main",
            "--item",
            &helmet_fixture.display().to_string(),
        ],
        &[],
        false,
    );
    assert_eq!(item_json["resolved_slot"], "Helmet");

    let death_json = run_cli_json_with_env(
        &paths.root,
        &[
            "death-log",
            "--damage-type",
            "physical",
            "--kind",
            "hit",
            "--source",
            "Boss Slam",
            "--no-eval",
        ],
        &[],
        false,
    );
    assert_eq!(death_json["entry"]["build_slug"], "shadow-main");
    assert!(
        character_dir(&paths, "shadow-main")
            .unwrap()
            .join("deaths.jsonl")
            .is_file()
    );

    let sup_json = run_cli_json_with_env(
        &paths.root,
        &[
            "supports",
            "--support",
            "Metadata/Items/Gems/SupportGemElementalFocus",
        ],
        &[],
        false,
    );
    assert_eq!(sup_json["evaluated_count"], 1);

    let audit_json = run_cli_json_with_env(
        &paths.root,
        &["audit", "--char", "shadow-main"],
        &[],
        true,
    );
    assert_eq!(audit_json["milestone"], "endgame");
    assert_eq!(audit_json["profile"], "balanced");

    let sens_json = run_cli_json_with_env(&paths.root, &["sensitivity"], &[], false);
    assert!(!sens_json["probes"].as_array().unwrap().is_empty());

    let solve_json = run_cli_json_with_env(
        &paths.root,
        &["solve-tree", "--backbone-only"],
        &[],
        false,
    );
    assert_eq!(solve_json["solved"], true);

    // 5. `char use`, `char update`, `char archive` via CLI
    let used = run_cli_json_with_env(&paths.root, &["char", "use", "duelist-alt"], &[], false);
    assert_eq!(used["active_slug"], "duelist-alt");

    let updated = run_cli_json_with_env(
        &paths.root,
        &["char", "update", "--level", "90", "--milestone", "early-maps"],
        &[],
        false,
    );
    assert_eq!(updated["character"]["current_level"], 90);
    assert_eq!(updated["character"]["current_milestone"], "early-maps");

    let archived = run_cli_json_with_env(&paths.root, &["char", "archive", "duelist-alt"], &[], false);
    assert_eq!(archived["character"]["archived"], true);
    assert_eq!(archived["active"], false);
}

#[test]
fn mcp_character_tools_and_char_fallback() {
    let (_tmp, paths) = create_temp_workspace();
    let shadow_fixture = fixture_path("regress/shadow_infiltrator_endgame.toml");
    let duelist_fixture = fixture_path("regress/duelist_maa_triset.toml");

    create_character(
        &paths,
        CreateCharacterOptions {
            slug: "shadow-mcp".to_string(),
            from: Some(shadow_fixture.display().to_string()),
            ..Default::default()
        },
    )
    .expect("create shadow-mcp");
    create_character(
        &paths,
        CreateCharacterOptions {
            slug: "duelist-mcp".to_string(),
            from: Some(duelist_fixture.display().to_string()),
            ..Default::default()
        },
    )
    .expect("create duelist-mcp");

    let mut server = McpServer::new(
        paths.clone(),
        McpServerConfig {
            boot_timeout: Duration::from_secs(30),
            default_request_timeout: Duration::from_secs(60),
            eager_worker: false,
        },
    )
    .expect("create McpServer");

    let _ = server.handle_line(
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-06-18" }
        })
        .to_string(),
    );

    // 1. `character_list`
    let list_resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "character_list", "arguments": {} }
            })
            .to_string(),
        )
        .expect("character_list");
    let list_sc = &list_resp.result.as_ref().unwrap()["structuredContent"];
    assert_eq!(list_sc["active_slug"], "shadow-mcp");
    assert_eq!(list_sc["characters"].as_array().unwrap().len(), 2);

    // 2. `character_use` -> switch to duelist-mcp
    let use_resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "character_use", "arguments": { "slug": "duelist-mcp" } }
            })
            .to_string(),
        )
        .expect("character_use");
    assert_eq!(
        use_resp.result.as_ref().unwrap()["structuredContent"]["active_slug"],
        "duelist-mcp"
    );

    // 3. `character_show` without slug inspects active character (duelist-mcp)
    let show_resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "character_show", "arguments": {} }
            })
            .to_string(),
        )
        .expect("character_show");
    assert_eq!(
        show_resp.result.as_ref().unwrap()["structuredContent"]["character"]["slug"],
        "duelist-mcp"
    );

    // 4. `check_tree` without `spec` falls back to active character (`duelist-mcp`), and with `char: "shadow-mcp"` overrides!
    let active_tree = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "check_tree", "arguments": {} }
            })
            .to_string(),
        )
        .expect("check_tree active");
    assert_eq!(
        active_tree.result.as_ref().unwrap()["structuredContent"]["class"],
        "Duelist"
    );

    let char_tree = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": { "name": "check_tree", "arguments": { "char": "shadow-mcp" } }
            })
            .to_string(),
        )
        .expect("check_tree char");
    assert_eq!(
        char_tree.result.as_ref().unwrap()["structuredContent"]["class"],
        "Shadow"
    );

    // 5. Passing both `spec` and `char` returns ERR_INVALID_PARAMS.
    let conflict_resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "check_tree",
                    "arguments": { "spec": shadow_fixture.display().to_string(), "char": "shadow-mcp" }
                }
            })
            .to_string(),
        )
        .expect("conflict response");
    assert_eq!(conflict_resp.error.as_ref().unwrap().code, ERR_INVALID_PARAMS);

    // 6. `eval` and `death_log` with `char`
    let eval_resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": { "name": "eval", "arguments": { "char": "shadow-mcp" } }
            })
            .to_string(),
        )
        .expect("eval char");
    assert_eq!(
        eval_resp.result.as_ref().unwrap()["structuredContent"]["character"]["class_name"],
        "Shadow"
    );

    let death_resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": {
                    "name": "death_log",
                    "arguments": {
                        "char": "shadow-mcp",
                        "damage_type": "chaos",
                        "kind": "hit",
                        "source": "MCP Chaos Hit",
                        "no_eval": true
                    }
                }
            })
            .to_string(),
        )
        .expect("death_log char");
    assert_eq!(
        death_resp.result.as_ref().unwrap()["structuredContent"]["entry"]["build_slug"],
        "shadow-mcp"
    );
    server.shutdown_worker();
}
