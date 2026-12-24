mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use poe2lab::buildspec::{
    BuildSpec, GemSpec, MilestoneContext, SkillGroup, buildspec_to_xml, decode_share_code,
    xml_to_buildspec,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::export::{
    Build, BuildPassiveEntry, ExportIndex, ExportOptions, ExportReport, ExportWarningCode,
    InstallError, InstallPathSource, MilestoneStageContext, MilestoneVariantSource,
    SerializeBuildOptions, StagingMode, derive_milestone_variant, format_item_additional_text,
    load_config_build_planner_dir, normalize_install_path, pure_windows_to_wsl_path,
    resolve_milestones_to_stage, run_export, run_export_with_legality, sanitize_filename_component,
    sanitize_note_preserving_markup, serialize_ggg_build, strip_braces, validate_ggg_build_json,
};
use serde::Deserialize;
use serde_json::Value as JsonValue;
use tempfile::tempdir;

static SHARED_EXPORT_INDEX: OnceLock<ExportIndex> = OnceLock::new();

fn shared_export_index() -> &'static ExportIndex {
    SHARED_EXPORT_INDEX.get_or_init(|| {
        let db = common::open_db();
        ExportIndex::load(&db).expect("load ExportIndex")
    })
}

/// Assert every JSON object in a `.build` document strictly matches §2.6 allowed keys only.
fn assert_strict_ggg_v1_json_keys(val: &JsonValue) {
    const ROOT_KEYS: &[&str] = &[
        "name",
        "author",
        "link",
        "description",
        "ascendancy",
        "passives",
        "skills",
        "inventory_slots",
    ];
    const PASSIVE_KEYS: &[&str] = &["id", "level_interval", "weapon_set", "additional_text"];
    const SKILL_KEYS: &[&str] = &["id", "level_interval", "additional_text", "support_skills"];
    const SUPPORT_KEYS: &[&str] = &["id", "level_interval", "additional_text"];
    const SLOT_KEYS: &[&str] = &[
        "inventory_id",
        "slot_x",
        "slot_y",
        "level_interval",
        "unique_name",
        "additional_text",
    ];

    let root = val.as_object().expect("root .build must be a JSON object");
    for k in root.keys() {
        assert!(
            ROOT_KEYS.contains(&k.as_str()),
            "unexpected top-level key `{k}` in .build JSON"
        );
    }

    if let Some(passives) = root.get("passives").and_then(JsonValue::as_array) {
        for p in passives {
            if let Some(obj) = p.as_object() {
                for k in obj.keys() {
                    assert!(
                        PASSIVE_KEYS.contains(&k.as_str()),
                        "unexpected BuildPassive key `{k}`"
                    );
                }
                if let Some(ws) = obj.get("weapon_set").and_then(JsonValue::as_u64) {
                    assert!(ws <= 2, "BuildPassive weapon_set={ws} exceeds 0..=2");
                }
            } else {
                assert!(p.is_string(), "passive entry must be object or string");
            }
        }
    }

    if let Some(skills) = root.get("skills").and_then(JsonValue::as_array) {
        for s in skills {
            if let Some(obj) = s.as_object() {
                for k in obj.keys() {
                    assert!(
                        SKILL_KEYS.contains(&k.as_str()),
                        "unexpected BuildSkill key `{k}`"
                    );
                }
                if let Some(sups) = obj.get("support_skills").and_then(JsonValue::as_array) {
                    for sup in sups {
                        if let Some(sobj) = sup.as_object() {
                            for k in sobj.keys() {
                                assert!(
                                    SUPPORT_KEYS.contains(&k.as_str()),
                                    "unexpected BuildSupport key `{k}`"
                                );
                            }
                        } else {
                            assert!(sup.is_string(), "support entry must be object or string");
                        }
                    }
                }
            } else {
                assert!(s.is_string(), "skill entry must be object or string");
            }
        }
    }

    if let Some(slots) = root.get("inventory_slots").and_then(JsonValue::as_array) {
        for sl in slots {
            let obj = sl
                .as_object()
                .expect("BuildInventorySlot must be a JSON object");
            for k in obj.keys() {
                assert!(
                    SLOT_KEYS.contains(&k.as_str()),
                    "unexpected BuildInventorySlot key `{k}`"
                );
            }
        }
    }
}

/// Assert every `{` and `}` in a PoE 2 markup string belongs solely to valid `<tag>{...}` markup
/// and braces are balanced with zero stray braces.
fn assert_valid_poe2_markup_braces(text: &str) {
    let chars: Vec<char> = text.chars().collect();
    let mut depth = 0i32;
    for (i, &c) in chars.iter().enumerate() {
        if c == '{' {
            assert!(
                i > 0 && chars[i - 1] == '>',
                "stray unprefixed `{{` at char {i} in markup:\n{text}"
            );
            depth += 1;
        } else if c == '}' {
            depth -= 1;
            assert!(depth >= 0, "unmatched `}}` at char {i} in markup:\n{text}");
        }
    }
    assert_eq!(depth, 0, "unclosed `{{` in markup:\n{text}");
}

#[test]
fn strict_ggg_schema_rejects_unknown_fields_and_invalid_ranges() {
    let bad_root = r#"{"name": "Test", "extra_field": 123}"#;
    assert!(validate_ggg_build_json(bad_root).is_err());

    let bad_passive = r#"{"name": "Test", "passives": [{"id": "six704", "bogus": true}]}"#;
    assert!(validate_ggg_build_json(bad_passive).is_err());

    let bad_skill = r#"{"name": "Test", "skills": [{"id": "g", "group_role": "boss"}]}"#;
    assert!(validate_ggg_build_json(bad_skill).is_err());

    let bad_sup =
        r#"{"name": "Test", "skills": [{"id": "g", "support_skills": [{"id": "s", "level": 1}]}]}"#;
    assert!(validate_ggg_build_json(bad_sup).is_err());

    let bad_slot =
        r#"{"name": "Test", "inventory_slots": [{"inventory_id": "Weapon1", "slot": "Weapon 1"}]}"#;
    assert!(validate_ggg_build_json(bad_slot).is_err());

    let bad_ws = r#"{"name": "Test", "passives": [{"id": "projectiles21_", "weapon_set": 3}]}"#;
    assert!(validate_ggg_build_json(bad_ws).is_err());

    let bad_interval =
        r#"{"name": "Test", "passives": [{"id": "six704", "level_interval": [50, 20]}]}"#;
    assert!(validate_ggg_build_json(bad_interval).is_err());
    let bad_interval_hi =
        r#"{"name": "Test", "passives": [{"id": "six704", "level_interval": [1, 101]}]}"#;
    assert!(validate_ggg_build_json(bad_interval_hi).is_err());

    let spike1 = fs::read_to_string(common::fixture_path(
        "build_spike/01_level_interval_and_overrides.build",
    ))
    .expect("read spike 01");
    let parsed1 = validate_ggg_build_json(&spike1).expect("spike 01 conforms to §2.6");
    assert_eq!(parsed1.ascendancy.as_deref(), Some("Shadow1"));

    let spike2 = fs::read_to_string(common::fixture_path(
        "build_spike/02_weapon_sets_and_set3.build",
    ))
    .expect("read spike 02");
    assert!(
        validate_ggg_build_json(&spike2).is_err(),
        "spike 02 has weapon_set=3 which violates §2.6 range 0..=2"
    );

    let spike3 = fs::read_to_string(common::fixture_path(
        "build_spike/03_unknown_id_and_no_class_start.build",
    ))
    .expect("read spike 03");
    validate_ggg_build_json(&spike3).expect("spike 03 JSON shape conforms to §2.6");
}

#[test]
fn passive_notes_and_item_markup_preserve_choices_and_strip_stray_braces() {
    let index = shared_export_index();
    let graph = common::shared_graph();

    let mut spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");

    spec.items[0].raw = r#"Rarity: RARE
Ember {Brace} Rod
Dueling Wand
Quality: 20
Implicits: 1
{enchant}Grants Skill: {Level 18} Spellslinger
{crafted}{range:0.5}72% increased {Spell} Damage
+3 to Level of all Fire Spell Skills {unclosed
"#
    .to_string();
    spec.items[0].note = Some("Look for {+3 Fire} and {Cast Speed}".to_string());
    spec.skills[0].gems[0].note = Some("Swap for {Boss} fight".to_string());

    let serialized = serialize_ggg_build(
        &spec,
        graph,
        index,
        &SerializeBuildOptions::for_milestone("Shadow Markup Check".to_string(), None),
    )
    .expect("serialize shadow");

    let json_val: JsonValue = serde_json::from_str(&serialized.json).expect("valid json");
    assert_strict_ggg_v1_json_keys(&json_val);

    let passives = serialized.build.passives.as_ref().expect("passives");
    let passive_by_id: BTreeMap<&str, &BuildPassiveEntry> =
        passives.iter().map(|p| (p.id(), p)).collect();

    let str_id = index.passives[&4203].string_id.as_str();
    let dex_id = index.passives[&11604].string_id.as_str();
    let int_id = index.passives[&31950].string_id.as_str();
    assert!(
        passive_by_id[str_id]
            .additional_text()
            .unwrap_or("")
            .contains("<b>{Strength}"),
        "expected Strength note on node 4203 ({str_id})"
    );
    assert!(
        passive_by_id[dex_id]
            .additional_text()
            .unwrap_or("")
            .contains("<b>{Dexterity}"),
        "expected Dexterity note on node 11604 ({dex_id})"
    );
    assert!(
        passive_by_id[int_id]
            .additional_text()
            .unwrap_or("")
            .contains("<b>{Intelligence}"),
        "expected Intelligence note on node 31950 ({int_id})"
    );

    let variant_id = index.passives[&42151].string_id.as_str();
    let variant_text = passive_by_id[variant_id]
        .additional_text()
        .expect("variant node 42151 must carry additional_text");
    assert!(variant_text.contains("Variant: <b>{"));
    assert_valid_poe2_markup_braces(variant_text);

    let socket_id = index.passives[&32671].string_id.as_str();
    let socket_text = passive_by_id[socket_id]
        .additional_text()
        .expect("jewel socket 32671 must carry additional_text");
    assert!(socket_text.contains("<b>{Jewel:}"));
    assert!(socket_text.contains("Dread Eye"));
    assert!(socket_text.contains("Sapphire"));
    assert!(socket_text.contains("14% increased Spell Damage"));
    assert_valid_poe2_markup_braces(socket_text);

    let slots = serialized
        .build
        .inventory_slots
        .as_ref()
        .expect("inventory_slots");
    let weapon1 = slots
        .iter()
        .find(|s| s.inventory_id == "Weapon1")
        .expect("Weapon1 slot");
    let w1_text = weapon1.additional_text.as_deref().expect("Weapon1 text");
    assert!(w1_text.contains("<rgb(255, 255, 119)>{<b>{Ember Brace Rod\nDueling Wand}}"));
    assert!(w1_text.contains("<i>{Look for +3 Fire and Cast Speed}"));
    assert!(w1_text.contains("72% increased Spell Damage"));
    assert!(!w1_text.contains("{crafted}"));
    assert!(!w1_text.contains("{range:"));
    assert_valid_poe2_markup_braces(w1_text);

    for p in passives {
        if let Some(txt) = p.additional_text() {
            assert_valid_poe2_markup_braces(txt);
        }
    }
    for sl in slots {
        if let Some(txt) = sl.additional_text.as_deref() {
            assert_valid_poe2_markup_braces(txt);
        }
    }

    let skill0 = serialized.build.skills.as_ref().expect("skills")[0]
        .as_object()
        .expect("skill0 object");
    assert_eq!(
        skill0.additional_text.as_deref(),
        Some("Swap for Boss fight")
    );

    assert_eq!(strip_braces("a{b}c{d"), "abcd");
    let item_with_runes = common::make_item(
        "helm",
        Some("Helmet"),
        "Rarity: RARE\nTest Helm\nGrinning Mask\nImplicits: 0\n+50 to maximum Life\n",
    );
    let formatted_with_rune =
        format_item_additional_text(&item_with_runes, &["Desert Rune".to_string()]);
    assert!(formatted_with_rune.contains("<i>{Rune: Desert Rune}"));
    assert_valid_poe2_markup_braces(&formatted_with_rune);
}

#[test]
fn structured_warnings_fire_for_meta_gems_ws3_extra_charms_and_unknown_ids() {
    let index = shared_export_index();
    let graph = common::shared_graph();

    let mut spec = common::load_fixture_spec("regress/duelist_maa_triset.toml");

    spec.skills.push(common::make_group(
        "boss",
        vec![1],
        false,
        "CoC Meta Group",
        vec![
            common::make_gem("Metadata/Items/Gems/SkillGemCastOnCritical", 20),
            common::make_gem("Metadata/Items/Gem/SkillGemFireball", 20),
        ],
    ));

    spec.skills[0].gems.push(common::make_gem(
        "Metadata/Items/Gems/SupportGemCompletelyBogus999",
        1,
    ));
    spec.skills[0].gems.push(common::make_gem(
        "Metadata/Items/Gems/SkillGemControlledDestructionSupport",
        1,
    ));

    spec.tree.nodes.push(999_999);

    spec.items.push(common::make_item(
        "charm-7",
        Some("Charm 7"),
        "Rarity: NORMAL\nThawing Charm\nImplicits: 1\nUsed when you become Frozen\n",
    ));
    spec.items.push(common::make_item(
        "mystery-slot-item",
        Some("Imaginary Pocket"),
        "Rarity: RARE\nVoid Token\nPrismatic Ring\nImplicits: 0\n+20 to maximum Life\n",
    ));
    spec.items.push(common::make_item(
        "mystery-unique",
        Some("Ring 3"),
        "Rarity: UNIQUE\nTotally Unlisted 1.0 Unique\nTotally Unlisted Base\nImplicits: 0\n+10 to Strength\n",
    ));

    let serialized = serialize_ggg_build(
        &spec,
        graph,
        index,
        &SerializeBuildOptions::for_milestone(
            "Warning Coverage Test".to_string(),
            Some("early-maps".to_string()),
        ),
    )
    .expect("serialization should succeed with structured warnings rather than crashing");

    validate_ggg_build_json(&serialized.json).expect("output remains strictly valid §2.6");
    let json_val: JsonValue = serde_json::from_str(&serialized.json).expect("parse json");
    assert_strict_ggg_v1_json_keys(&json_val);

    let codes: Vec<ExportWarningCode> = serialized.warnings.iter().map(|w| w.code).collect();

    let ws3_warnings: BTreeSet<&str> = serialized
        .warnings
        .iter()
        .filter(|w| w.code == ExportWarningCode::WeaponSet3Passive)
        .map(|w| {
            assert!(w.dropped, "WS3 passive warning must report dropped=true");
            w.entity_id.as_deref().expect("ws3 entity_id")
        })
        .collect();
    assert_eq!(
        ws3_warnings,
        BTreeSet::from([
            "armour_and_evasion27",
            "dexterity28",
            "duelist_mercenary_notable2",
            "projectiles21_",
            "projectiles7",
        ])
    );

    assert!(codes.contains(&ExportWarningCode::MetaGemUnsupported));
    let skill_ids: Vec<&str> = serialized
        .build
        .skills
        .as_ref()
        .expect("skills")
        .iter()
        .map(|s| s.id())
        .collect();
    assert!(
        !skill_ids.contains(&"Metadata/Items/Gems/SkillGemCastOnCritical"),
        "Meta gem must not be emitted into .build skills"
    );

    assert!(codes.contains(&ExportWarningCode::UnknownGemId));
    for s in serialized.build.skills.as_ref().expect("skills") {
        assert!(
            !s.support_ids()
                .contains(&"Metadata/Items/Gems/SupportGemCompletelyBogus999")
        );
    }
    assert!(
        serialized.build.skills.as_ref().expect("skills")[0]
            .support_ids()
            .contains(&"Metadata/Items/Gems/SupportGemControlledDestruction"),
        "pob_id must resolve to canonical GGG gameId"
    );

    assert!(codes.contains(&ExportWarningCode::UnknownPassiveId));

    assert!(codes.contains(&ExportWarningCode::CharmBeyondMappedSlots));

    assert!(codes.contains(&ExportWarningCode::UnknownInventorySlot));
    assert!(codes.contains(&ExportWarningCode::UnknownUniqueItem));
    assert!(codes.contains(&ExportWarningCode::UnknownItemBase));

    let mut bad_asc_spec = spec.clone();
    bad_asc_spec.character.ascendancy = "BogusAscendancy99".to_string();
    let bad_asc_ser = serialize_ggg_build(
        &bad_asc_spec,
        graph,
        index,
        &SerializeBuildOptions::for_milestone("Bad Asc Test".to_string(), None),
    )
    .expect("serialize with bad ascendancy");
    assert!(bad_asc_ser.build.ascendancy.is_none());
    assert!(
        bad_asc_ser
            .warnings
            .iter()
            .any(|w| w.code == ExportWarningCode::UnknownAscendancyId && w.dropped)
    );
}

#[derive(Debug, Deserialize)]
struct PobExportProbeResult {
    no_selection_counts: PobExportCounts,
    passives: Vec<PobExportPassive>,
    ascendancy: Option<String>,
    player_skills: Vec<PobExportSkill>,
    all_skills: Vec<PobExportSkill>,
    inventory_slots: Vec<PobExportSlot>,
}

#[derive(Debug, Deserialize)]
struct PobExportCounts {
    passives: usize,
    skills: usize,
    inventory_slots: usize,
}

#[derive(Debug, Deserialize)]
struct PobExportPassive {
    id: String,
    weapon_set: u8,
}

#[derive(Debug, Deserialize)]
struct PobExportSkill {
    id: String,
    #[serde(default)]
    support_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct PobExportSlot {
    inventory_id: String,
    slot_x: u32,
}

/// Invoke unmodified `vendor/PathOfBuilding-PoE2/src/Modules/BuildExportPoE2.lua` once via the
/// pinned `.runtime/bin/luajit` binary across all `xml_paths` with an explicit `selection` table.
fn probe_pob2_build_export_batch(
    paths: &WorkspacePaths,
    xml_paths: &[&Path],
) -> Vec<PobExportProbeResult> {
    let lua_code = r#"
_G.print = function(...) end
dofile("HeadlessWrapper.lua")
if main then
    main.disableDevAutoSave = true
    main.saveNewModCache = false
end
local dkjson = require("dkjson")
local BuildExport = require("Modules/BuildExportPoE2")

local function extract_support_ids(s)
    local out = {}
    if s.support_skills then
        for _, sup in ipairs(s.support_skills) do
            if type(sup) == "string" then
                table.insert(out, sup)
            elseif type(sup) == "table" and sup.id then
                table.insert(out, sup.id)
            end
        end
    end
    return out
end

local raw_paths = assert(os.getenv("PROBE_XML_PATHS"), "missing PROBE_XML_PATHS env")
local xml_paths = assert(dkjson.decode(raw_paths))
local results = {}
for _, xml_path in ipairs(xml_paths) do
    local f = assert(io.open(xml_path, "r"))
    local xml = f:read("*a")
    f:close()

    if GlobalCache and GlobalCache.cachedData then
        wipeGlobalCache()
    end
    loadBuildFromXML(xml, "cross-check")

    local empty_tbl = BuildExport.BuildTable(build, { name = "no-selection" }, nil)

    local sel = {
        specIndex = build.treeTab.activeSpec,
        skillSetId = build.skillsTab.activeSkillSetId,
        itemSetId = build.itemsTab.activeItemSetId,
    }
    local tbl = BuildExport.BuildTable(build, { name = "cross-check" }, sel)

    local skillSet = build.skillsTab.skillSets[sel.skillSetId]
    local player_group_count = 0
    for _, group in ipairs(skillSet.socketGroupList or {}) do
        if group.enabled ~= false and group.gemList and #group.gemList > 0 and group.source == nil then
            player_group_count = player_group_count + 1
        end
    end

    local all_skills = {}
    local player_skills = {}
    for idx, s in ipairs(tbl.skills or {}) do
        local entry = { id = s.id, support_ids = extract_support_ids(s) }
        table.insert(all_skills, entry)
        if idx <= player_group_count then
            table.insert(player_skills, entry)
        end
    end

    local slots = {}
    for _, sl in ipairs(tbl.inventory_slots or {}) do
        table.insert(slots, { inventory_id = sl.inventory_id, slot_x = sl.slot_x or 0 })
    end

    local passives = {}
    for _, p in ipairs(tbl.passives or {}) do
        table.insert(passives, { id = p.id, weapon_set = p.weapon_set or 0 })
    end

    table.insert(results, {
        no_selection_counts = {
            passives = #(empty_tbl.passives or {}),
            skills = #(empty_tbl.skills or {}),
            inventory_slots = #(empty_tbl.inventory_slots or {}),
        },
        ascendancy = tbl.ascendancy,
        passives = passives,
        player_skills = player_skills,
        all_skills = all_skills,
        inventory_slots = slots,
    })
end

io.stdout:write(dkjson.encode(results), "\n")
"#;

    let xml_paths_json = serde_json::to_string(
        &xml_paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
    )
    .expect("serialize PROBE_XML_PATHS");

    let output = common::run_luajit_probe(paths, lua_code, &[("PROBE_XML_PATHS", &xml_paths_json)]);

    assert!(
        output.status.success(),
        "BuildExportPoE2 probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("failed to parse probe JSON ({e}):\n{stdout}"))
}

#[test]
fn exported_passive_skill_and_slot_ids_match_pob2_build_export_on_fixtures() {
    let paths = common::workspace_paths();
    let index = shared_export_index();
    let graph = common::shared_graph();
    let milestones = common::shared_milestones();
    let tmp = tempdir().expect("tempdir");

    let shadow_spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    let shadow_ctx = milestones
        .get(&shadow_spec.meta.milestone)
        .expect("endgame milestone")
        .to_milestone_context();
    let shadow_xml_path = tmp.path().join("shadow.xml");
    fs::write(
        &shadow_xml_path,
        buildspec_to_xml(&shadow_spec, &shadow_ctx).expect("render shadow XML"),
    )
    .expect("write shadow XML");

    let duelist_spec = common::load_fixture_spec("regress/duelist_maa_triset.toml");
    let duelist_ctx = milestones
        .get(&duelist_spec.meta.milestone)
        .expect("early-maps milestone")
        .to_milestone_context();
    let duelist_xml_path = tmp.path().join("duelist.xml");
    fs::write(
        &duelist_xml_path,
        buildspec_to_xml(&duelist_spec, &duelist_ctx).expect("render duelist XML"),
    )
    .expect("write duelist XML");

    let [pob_shadow, pob_duelist]: [PobExportProbeResult; 2] =
        probe_pob2_build_export_batch(&paths, &[&shadow_xml_path, &duelist_xml_path])
            .try_into()
            .expect("expected 2 BuildExportPoE2 probe results");

    {
        let pob = pob_shadow;
        assert_eq!(pob.no_selection_counts.passives, 0);
        assert_eq!(pob.no_selection_counts.skills, 0);
        assert_eq!(pob.no_selection_counts.inventory_slots, 0);

        let rust_ser = serialize_ggg_build(
            &shadow_spec,
            graph,
            index,
            &SerializeBuildOptions::for_milestone("Shadow".to_string(), None),
        )
        .expect("serialize shadow");
        assert!(
            rust_ser.warnings.is_empty(),
            "shadow fixture should have zero export warnings, got {:?}",
            rust_ser.warnings
        );

        assert_eq!(rust_ser.build.ascendancy, pob.ascendancy);

        let rust_passives: BTreeSet<(String, u8)> = rust_ser
            .build
            .passives
            .as_ref()
            .expect("passives")
            .iter()
            .map(|p| (p.id().to_string(), p.weapon_set()))
            .collect();
        let pob_passives: BTreeSet<(String, u8)> = pob
            .passives
            .iter()
            .map(|p| (p.id.clone(), p.weapon_set))
            .collect();
        assert_eq!(
            rust_passives, pob_passives,
            "Shadow passive (id, weapon_set) sets must match BuildExportPoE2.BuildTable 1:1"
        );
        assert!(rust_passives.contains(&("six704".to_string(), 0)));
        assert!(rust_passives.contains(&("AscendancyShadow2Start".to_string(), 0)));
        assert!(rust_passives.contains(&("attack_speed25".to_string(), 0)));
        assert!(rust_passives.contains(&("attack_speed27".to_string(), 0)));

        let rust_skills: Vec<(String, Vec<String>)> = rust_ser
            .build
            .skills
            .as_ref()
            .expect("skills")
            .iter()
            .map(|s| {
                (
                    s.id().to_string(),
                    s.support_ids().into_iter().map(ToOwned::to_owned).collect(),
                )
            })
            .collect();
        let pob_skills: Vec<(String, Vec<String>)> = pob
            .player_skills
            .iter()
            .map(|s| (s.id.clone(), s.support_ids.clone()))
            .collect();
        assert_eq!(
            rust_skills, pob_skills,
            "Shadow player-socketed skills & supports must match BuildExportPoE2.BuildTable 1:1"
        );
        assert!(pob.all_skills.len() >= pob.player_skills.len());

        let rust_slots: BTreeSet<(String, u32)> = rust_ser
            .build
            .inventory_slots
            .as_ref()
            .expect("slots")
            .iter()
            .map(|s| (s.inventory_id.clone(), s.slot_x.unwrap_or(0)))
            .collect();
        let pob_slots: BTreeSet<(String, u32)> = pob
            .inventory_slots
            .iter()
            .map(|s| (s.inventory_id.clone(), s.slot_x))
            .collect();
        assert_eq!(
            rust_slots, pob_slots,
            "Shadow inventory slots must match BuildExportPoE2.BuildTable 1:1"
        );
    }

    {
        let pob = pob_duelist;

        let rust_ser = serialize_ggg_build(
            &duelist_spec,
            graph,
            index,
            &SerializeBuildOptions::for_milestone("Duelist".to_string(), None),
        )
        .expect("serialize duelist");

        assert_eq!(rust_ser.build.ascendancy, pob.ascendancy);

        let rust_passives: BTreeSet<(String, u8)> = rust_ser
            .build
            .passives
            .as_ref()
            .expect("passives")
            .iter()
            .map(|p| (p.id().to_string(), p.weapon_set()))
            .collect();
        let pob_ws012: BTreeSet<(String, u8)> = pob
            .passives
            .iter()
            .filter(|p| p.weapon_set <= 2)
            .map(|p| (p.id.clone(), p.weapon_set))
            .collect();
        assert_eq!(
            rust_passives, pob_ws012,
            "Duelist WS0/WS1/WS2 passives must match BuildExportPoE2.BuildTable 1:1"
        );

        let warned_ws3_ids: BTreeSet<String> = rust_ser
            .warnings
            .iter()
            .filter(|w| w.code == ExportWarningCode::WeaponSet3Passive && w.dropped)
            .filter_map(|w| w.entity_id.clone())
            .collect();
        let pob_ws3_ids: BTreeSet<String> = pob
            .passives
            .iter()
            .filter(|p| p.weapon_set == 3)
            .map(|p| p.id.clone())
            .collect();
        assert_eq!(
            warned_ws3_ids, pob_ws3_ids,
            "Duelist WEAPON_SET_3_PASSIVE warning IDs must match PoB2 WS3 passive IDs 1:1"
        );
        assert_eq!(warned_ws3_ids.len(), 5);

        let rust_skills: Vec<(String, Vec<String>)> = rust_ser
            .build
            .skills
            .as_ref()
            .expect("skills")
            .iter()
            .map(|s| {
                (
                    s.id().to_string(),
                    s.support_ids().into_iter().map(ToOwned::to_owned).collect(),
                )
            })
            .collect();
        let pob_skills: Vec<(String, Vec<String>)> = pob
            .player_skills
            .iter()
            .map(|s| (s.id.clone(), s.support_ids.clone()))
            .collect();
        assert_eq!(
            rust_skills, pob_skills,
            "Duelist player-socketed skills & supports must match BuildExportPoE2.BuildTable 1:1"
        );

        let rust_slots: BTreeSet<(String, u32)> = rust_ser
            .build
            .inventory_slots
            .as_ref()
            .expect("slots")
            .iter()
            .map(|s| (s.inventory_id.clone(), s.slot_x.unwrap_or(0)))
            .collect();
        let pob_slots: BTreeSet<(String, u32)> = pob
            .inventory_slots
            .iter()
            .map(|s| (s.inventory_id.clone(), s.slot_x))
            .collect();
        assert_eq!(
            rust_slots, pob_slots,
            "Duelist inventory slots (including Weapon3) must match BuildExportPoE2.BuildTable 1:1"
        );
        assert!(rust_slots.contains(&("Weapon3".to_string(), 0)));

        let helm_slot = rust_ser
            .build
            .inventory_slots
            .as_ref()
            .expect("slots")
            .iter()
            .find(|s| s.inventory_id == "Helm1")
            .expect("Helm1 slot");
        assert!(
            helm_slot
                .additional_text
                .as_deref()
                .unwrap_or("")
                .contains("Rune: Desert Rune")
        );
    }
}

#[test]
fn share_code_round_trip_and_milestone_prefixes_verify_cleanly_in_pob2_worker() {
    let paths = common::workspace_paths();
    let db = common::open_db();
    let index = shared_export_index();
    let graph = common::shared_graph();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter = common::shared_starter_profiles();
    let balanced = guardrails.get("balanced").expect("balanced profile");
    let tmp = tempdir().expect("tempdir");

    let mut sup = common::lock_supervisor();

    for (fixture_rel, active_sets, expected_milestone_count) in [
        (
            "regress/shadow_infiltrator_endgame.toml",
            vec![1u8, 2u8],
            8usize,
        ),
        (
            "regress/duelist_maa_triset.toml",
            vec![1u8, 2u8, 3u8],
            7usize,
        ),
    ] {
        let fpath = common::fixture_path(fixture_rel);
        let out_dir = tmp.path().join(
            fpath
                .file_stem()
                .expect("stem")
                .to_string_lossy()
                .to_string(),
        );
        let opts = ExportOptions {
            out_dir: Some(out_dir.clone()),
            ..ExportOptions::default()
        };

        let report =
            run_export(&paths, &fpath.display().to_string(), &opts).expect("run_export fixture");
        assert_eq!(report.staged_files.len(), expected_milestone_count);

        let disk_code = fs::read_to_string(&report.share_code_path)
            .expect("read share code file")
            .trim()
            .to_string();
        assert_eq!(disk_code, report.share_code);

        let decoded_xml = decode_share_code(&disk_code).expect("decode exported share code");
        let spec = BuildSpec::from_file(&fpath).expect("load spec");
        let target_ctx = MilestoneContext::for_milestone(&spec.meta.milestone).expect("ctx");
        let direct_xml = buildspec_to_xml(&spec, &target_ctx).expect("render direct XML");
        assert_eq!(
            decoded_xml, direct_xml,
            "share code must decode byte-identically"
        );

        let reparsed_spec = xml_to_buildspec(&decoded_xml).expect("parse XML back to BuildSpec");
        let re_rendered_xml =
            buildspec_to_xml(&reparsed_spec, &target_ctx).expect("re-render XML from parsed spec");

        sup.load_xml(&direct_xml).expect("load direct XML");
        let mut direct_evals = Vec::new();
        for &ws in &active_sets {
            direct_evals.push(sup.eval(Some(ws), None).expect("eval direct"));
        }

        sup.load_xml(&decoded_xml)
            .expect("load share-code decoded XML");
        for (idx, &ws) in active_sets.iter().enumerate() {
            let rt_eval = sup.eval(Some(ws), None).expect("eval decoded");
            assert_eq!(
                rt_eval.outputs, direct_evals[idx].outputs,
                "{fixture_rel} WS{ws} share-code round-trip outputs must match identically"
            );
            assert_eq!(
                rt_eval.non_finite_outputs, direct_evals[idx].non_finite_outputs,
                "{fixture_rel} WS{ws} non-finite outputs must match"
            );
            assert_eq!(
                rt_eval.skill_dps, direct_evals[idx].skill_dps,
                "{fixture_rel} WS{ws} skill_dps must match"
            );
        }

        sup.load_xml(&re_rendered_xml)
            .expect("load reparsed+rerendered XML");
        for (idx, &ws) in active_sets.iter().enumerate() {
            let re_eval = sup.eval(Some(ws), None).expect("eval re-rendered");
            assert_eq!(
                re_eval.outputs, direct_evals[idx].outputs,
                "{fixture_rel} WS{ws} BuildSpec->XML->ShareCode->XML->BuildSpec->XML outputs must match"
            );
        }

        let mut prev_ws0_ids: Option<BTreeSet<String>> = None;
        for sf in &report.staged_files {
            assert!(
                sf.tree_legal,
                "{fixture_rel} milestone '{}' tree must be legal, violations: {:?}",
                sf.milestone, sf.tree_violations
            );
            let raw_build = fs::read_to_string(&sf.path).expect("read staged .build");
            let parsed_build: Build =
                validate_ggg_build_json(&raw_build).expect("staged .build strictly matches §2.6");
            let raw_val: JsonValue = serde_json::from_str(&raw_build).expect("parse json");
            assert_strict_ggg_v1_json_keys(&raw_val);

            let ws0_ids: BTreeSet<String> = parsed_build
                .passives
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .filter(|p| p.weapon_set() == 0)
                .map(|p| p.id().to_string())
                .collect();
            if let Some(prev) = &prev_ws0_ids {
                assert!(
                    prev.is_subset(&ws0_ids),
                    "{fixture_rel} milestone '{}' Set 0 passives must be a superset of previous milestone (diff: {:?})",
                    sf.milestone,
                    prev.difference(&ws0_ids).collect::<Vec<_>>()
                );
            }
            prev_ws0_ids = Some(ws0_ids);
        }

        let ms_list =
            resolve_milestones_to_stage(milestones, &spec.meta.milestone, None).expect("ms list");
        for (idx, ms_name) in ms_list.iter().enumerate() {
            let ms_prof = milestones.get(ms_name).expect("ms prof");
            let stage_ctx = MilestoneStageContext::full(
                ms_prof,
                balanced,
                starter,
                graph,
                Some(index),
                &db,
                true,
            );
            let stage = derive_milestone_variant(&spec, Some(&fpath), &stage_ctx, idx)
                .expect("derive milestone");
            assert!(
                stage.tree_validation.legal,
                "{fixture_rel} derived '{ms_name}' must be legal: {:?}",
                stage.tree_validation.violations
            );

            let stage_xml = buildspec_to_xml(&stage.spec, &ms_prof.to_milestone_context())
                .expect("render stage XML");
            let loaded = sup.load_xml(&stage_xml).unwrap_or_else(|e| {
                panic!("{fixture_rel} milestone '{ms_name}' failed worker load: {e}")
            });
            assert!(
                loaded.applied_state.dropped_passives.is_empty(),
                "{fixture_rel} '{ms_name}' dropped passives: {:?}",
                loaded.applied_state.dropped_passives
            );
            assert!(
                loaded.applied_state.unassigned_attribute_nodes.is_empty(),
                "{fixture_rel} '{ms_name}' unassigned attr nodes: {:?}",
                loaded.applied_state.unassigned_attribute_nodes
            );
            assert!(
                loaded.applied_state.unresolved_gems.is_empty(),
                "{fixture_rel} '{ms_name}' unresolved gems: {:?}",
                loaded.applied_state.unresolved_gems
            );
            let overspend_warnings: Vec<&String> = loaded
                .applied_state
                .warnings
                .iter()
                .filter(|w| w.to_ascii_lowercase().contains("too many"))
                .collect();
            assert!(
                overspend_warnings.is_empty(),
                "{fixture_rel} '{ms_name}' unexpected passive point overspend warnings: {:?}",
                overspend_warnings
            );
        }
    }
}

#[test]
fn install_refuses_missing_directory_without_create_and_succeeds_with_create() {
    let paths = common::workspace_paths();
    let tmp = tempdir().expect("tempdir");

    assert_eq!(
        pure_windows_to_wsl_path(r"C:\Users\mitch\Documents\My Games\Path of Exile 2\BuildPlanner"),
        Some(PathBuf::from(
            "/mnt/c/Users/mitch/Documents/My Games/Path of Exile 2/BuildPlanner"
        ))
    );
    assert_eq!(
        pure_windows_to_wsl_path("D:/PoE2/BuildPlanner"),
        Some(PathBuf::from("/mnt/d/PoE2/BuildPlanner"))
    );
    let (norm, win) = normalize_install_path(r"C:\Users\mitch\CustomPlanner");
    assert_eq!(norm, PathBuf::from("/mnt/c/Users/mitch/CustomPlanner"));
    assert_eq!(win.as_deref(), Some(r"C:\Users\mitch\CustomPlanner"));

    let fake_ws = tmp.path().join("fake_ws");
    fs::create_dir_all(&fake_ws).expect("mkdir fake_ws");
    fs::write(
        fake_ws.join("poe2lab.toml"),
        "[export]\nbuild_planner_dir = 'C:\\Users\\mitch\\Documents\\My Games\\Path of Exile 2\\BuildPlanner'\n",
    )
    .expect("write poe2lab.toml");
    let loaded_cfg = load_config_build_planner_dir(&fake_ws)
        .expect("load config")
        .expect("config present");
    assert_eq!(
        loaded_cfg.0,
        PathBuf::from("/mnt/c/Users/mitch/Documents/My Games/Path of Exile 2/BuildPlanner")
    );

    let out_dir = tmp.path().join("staged_export");
    let missing_planner_dir = tmp
        .path()
        .join("mnt_c_sim")
        .join("Documents")
        .join("My Games")
        .join("Path of Exile 2")
        .join("BuildPlanner");
    assert!(!missing_planner_dir.exists());

    let shadow_fixture = common::fixture_path("regress/shadow_infiltrator_endgame.toml")
        .display()
        .to_string();

    let err = run_export(
        &paths,
        &shadow_fixture,
        &ExportOptions {
            out_dir: Some(out_dir.clone()),
            milestones: Some(vec!["act1".to_string(), "endgame".to_string()]),
            install: true,
            create: false,
            install_dir: Some(missing_planner_dir.clone()),
            ..ExportOptions::default()
        },
    )
    .expect_err("must refuse to create missing BuildPlanner dir without --create");

    let inst_err = err
        .downcast_ref::<InstallError>()
        .expect("error must be InstallError::DirectoryMissing");
    assert!(
        matches!(inst_err, InstallError::DirectoryMissing { .. }),
        "expected DirectoryMissing, got {inst_err:?}"
    );
    assert!(
        !missing_planner_dir.exists(),
        "missing directory must NOT have been created without --create"
    );

    let ok_report = run_export(
        &paths,
        &shadow_fixture,
        &ExportOptions {
            out_dir: Some(out_dir.clone()),
            milestones: Some(vec!["act1".to_string(), "endgame".to_string()]),
            install: true,
            create: true,
            install_dir: Some(missing_planner_dir.clone()),
            ..ExportOptions::default()
        },
    )
    .expect("install with --create should succeed");

    let inst = ok_report.install.expect("install report present");
    assert!(inst.created_dir);
    assert_eq!(inst.resolution_source, InstallPathSource::CliFlag);
    assert_eq!(inst.installed_files.len(), 2);
    assert!(missing_planner_dir.is_dir());

    for f in &inst.installed_files {
        assert!(f.filename.ends_with(".build"));
        let src_bytes = fs::read(&f.source_path).expect("read src");
        let dst_bytes = fs::read(&f.destination_path).expect("read dst");
        assert_eq!(src_bytes, dst_bytes);
    }
    assert!(
        !missing_planner_dir
            .join("shadow-infiltrator-endgame.pob2.txt")
            .exists()
    );

    let rerun = run_export(
        &paths,
        &shadow_fixture,
        &ExportOptions {
            out_dir: Some(out_dir.clone()),
            milestones: Some(vec!["endgame".to_string()]),
            install: true,
            create: false,
            install_dir: Some(missing_planner_dir),
            ..ExportOptions::default()
        },
    )
    .expect("install to existing dir without --create should succeed");
    assert!(!rerun.install.expect("install report").created_dir);

    let regular_file = tmp.path().join("not_a_dir");
    fs::write(&regular_file, "file").expect("write regular file");
    let not_dir_err = run_export(
        &paths,
        &shadow_fixture,
        &ExportOptions {
            out_dir: Some(out_dir),
            milestones: Some(vec!["endgame".to_string()]),
            install: true,
            create: true,
            install_dir: Some(regular_file),
            ..ExportOptions::default()
        },
    )
    .expect_err("regular file target must fail");
    assert!(matches!(
        not_dir_err.downcast_ref::<InstallError>(),
        Some(InstallError::NotADirectory { .. })
    ));
}

#[test]
fn cli_export_subcommand_json_and_install_flags_work() {
    let tmp = tempdir().expect("tempdir");
    let out_dir = tmp.path().join("cli_out");
    let install_dir = tmp.path().join("cli_install_dir");
    let fixture = common::fixture_path("regress/duelist_maa_triset.toml");

    let output = common::poe2lab_cmd()
        .args([
            "export",
            &fixture.display().to_string(),
            "--out",
            &out_dir.display().to_string(),
            "--json",
        ])
        .output()
        .expect("run poe2lab export");
    assert!(
        output.status.success(),
        "cli export failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: ExportReport =
        serde_json::from_slice(&output.stdout).expect("parse ExportReport JSON");
    assert_eq!(report.slug, "duelist-maa-triset");
    assert_eq!(report.staged_files.len(), 7);
    assert!(Path::new(&report.share_code_path).is_file());
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.code == ExportWarningCode::WeaponSet3Passive)
    );

    let fail_install = common::poe2lab_cmd()
        .args([
            "export",
            &fixture.display().to_string(),
            "--out",
            &out_dir.display().to_string(),
            "--install",
            "--install-dir",
            &install_dir.display().to_string(),
        ])
        .output()
        .expect("run poe2lab export --install");
    assert!(!fail_install.status.success());
    assert!(!install_dir.exists());

    let ok_install = common::poe2lab_cmd()
        .args([
            "export",
            &fixture.display().to_string(),
            "--out",
            &out_dir.display().to_string(),
            "--install",
            "--create",
            "--install-dir",
            &install_dir.display().to_string(),
            "--json",
        ])
        .output()
        .expect("run poe2lab export --install --create");
    assert!(
        ok_install.status.success(),
        "cli export --install --create failed: {}",
        String::from_utf8_lossy(&ok_install.stderr)
    );
    let inst_report: ExportReport =
        serde_json::from_slice(&ok_install.stdout).expect("parse install ExportReport JSON");
    assert_eq!(
        inst_report
            .install
            .expect("install report")
            .installed_files
            .len(),
        7
    );

    let (_iso_dir, iso_paths) = common::create_temp_workspace();
    let default_out_report = run_export(
        &iso_paths,
        &fixture.display().to_string(),
        &ExportOptions {
            milestones: Some(vec!["act1".to_string(), "early-maps".to_string()]),
            ..ExportOptions::default()
        },
    )
    .expect("export to default builds/<slug>/export/");
    let expected_default_dir = iso_paths
        .root
        .join("builds")
        .join("duelist-maa-triset")
        .join("export");
    assert_eq!(
        PathBuf::from(&default_out_report.out_dir),
        expected_default_dir
    );
    assert!(
        expected_default_dir
            .join("duelist-maa-triset.pob2.txt")
            .is_file()
    );
    assert!(
        expected_default_dir
            .join("duelist-maa-triset_01_act1.build")
            .is_file()
    );
    assert!(
        expected_default_dir
            .join("duelist-maa-triset_02_early-maps.build")
            .is_file()
    );

    let share_out = tmp.path().join("share_cli_out");
    let pretty_out = common::poe2lab_cmd()
        .args([
            "export",
            &default_out_report.share_code,
            "--out",
            &share_out.display().to_string(),
            "--milestone",
            "early-maps",
        ])
        .output()
        .expect("run poe2lab export with share code");
    assert!(
        pretty_out.status.success(),
        "cli export from share code failed: {}",
        String::from_utf8_lossy(&pretty_out.stderr)
    );
    let stdout_str = String::from_utf8_lossy(&pretty_out.stdout);
    assert!(stdout_str.contains("poe2lab export:"));
    assert!(stdout_str.contains("share_code:"));
}

#[test]
fn f11_h23_rejects_illegal_target_and_staged_trees_and_never_installs_illegal() {
    assert!(!ExportOptions::default().strict_ws_pool);

    let paths = common::workspace_paths();
    let tmp = tempdir().expect("tempdir");

    let mut bad_target = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    bad_target.tree.nodes.push(97);
    let bad_target_path = tmp.path().join("bad_target.toml");
    fs::write(&bad_target_path, bad_target.to_toml_string().unwrap()).expect("write bad_target");

    let rejected_out = tmp.path().join("rejected_out");
    let err = run_export(
        &paths,
        &bad_target_path.display().to_string(),
        &ExportOptions {
            out_dir: Some(rejected_out.clone()),
            ..ExportOptions::default()
        },
    )
    .expect_err("illegal target tree must be rejected by run_export");
    assert!(
        err.to_string().contains("illegal passive tree"),
        "unexpected error message: {err}"
    );
    assert!(
        !rejected_out.exists(),
        "must reject illegal target tree BEFORE creating out_dir"
    );

    let allow_out = tmp.path().join("allow_illegal_out");
    let allow_report = run_export_with_legality(
        &paths,
        &bad_target_path.display().to_string(),
        &ExportOptions {
            out_dir: Some(allow_out.clone()),
            milestones: Some(vec!["endgame".to_string()]),
            ..ExportOptions::default()
        },
        true,
    )
    .expect("allow_illegal=true without install should succeed locally");
    assert_eq!(allow_report.staged_files.len(), 1);
    assert!(!allow_report.staged_files[0].tree_legal);
    assert!(!allow_report.staged_files[0].tree_violations.is_empty());
    assert!(Path::new(&allow_report.share_code_path).is_file());

    let blocked_out = tmp.path().join("blocked_install_out");
    let blocked_install_dir = tmp.path().join("blocked_planner");
    let install_err = run_export_with_legality(
        &paths,
        &bad_target_path.display().to_string(),
        &ExportOptions {
            out_dir: Some(blocked_out.clone()),
            milestones: Some(vec!["endgame".to_string()]),
            install: true,
            create: true,
            install_dir: Some(blocked_install_dir.clone()),
            ..ExportOptions::default()
        },
        true,
    )
    .expect_err("--install must ALWAYS refuse illegal trees even with allow_illegal=true");
    assert!(
        install_err.to_string().contains("--install"),
        "unexpected install refusal message: {install_err}"
    );
    assert!(
        !blocked_out.exists(),
        "refused --install must not write local export dir"
    );
    assert!(
        !blocked_install_dir.exists(),
        "refused --install must not create BuildPlanner dir"
    );

    let staged_dir = tmp.path().join("illegal_staged");
    fs::create_dir_all(&staged_dir).expect("mkdir staged_dir");
    let base_path = staged_dir.join("spec.toml");
    fs::copy(
        common::fixture_path("regress/shadow_infiltrator_endgame.toml"),
        &base_path,
    )
    .expect("copy base spec");
    fs::write(
        staged_dir.join("spec.act1.toml"),
        "[character]\nascendancy = \"\"\nlevel = 16\n\n[tree]\nnodes = [97]\nweapon_set_1 = []\nweapon_set_2 = []\nvariants = {}\njewels = {}\n",
    )
    .expect("write illegal act1 override");

    let staged_out = tmp.path().join("staged_rejected_out");
    let staged_err = run_export(
        &paths,
        &base_path.display().to_string(),
        &ExportOptions {
            out_dir: Some(staged_out.clone()),
            ..ExportOptions::default()
        },
    )
    .expect_err("illegal staged override tree must be rejected");
    assert!(
        staged_err.to_string().contains("staged milestone 'act1'"),
        "expected staged milestone name in error: {staged_err}"
    );
    assert!(!staged_out.exists());
    let cli_reject = common::poe2lab_cmd()
        .args([
            "export",
            &bad_target_path.display().to_string(),
            "--out",
            &tmp.path().join("cli_rej").display().to_string(),
        ])
        .output()
        .expect("run cli export on illegal tree");
    assert!(!cli_reject.status.success());

    let cli_allow = common::poe2lab_cmd()
        .args([
            "export",
            &bad_target_path.display().to_string(),
            "--out",
            &tmp.path().join("cli_allow").display().to_string(),
            "--milestone",
            "endgame",
            "--allow-illegal",
            "--json",
        ])
        .output()
        .expect("run cli export --allow-illegal");
    assert!(
        cli_allow.status.success(),
        "cli --allow-illegal failed: {}",
        String::from_utf8_lossy(&cli_allow.stderr)
    );
    let cli_report: ExportReport = serde_json::from_slice(&cli_allow.stdout).expect("parse json");
    assert!(!cli_report.staged_files[0].tree_legal);

    let cli_install_dir = tmp.path().join("cli_illegal_planner");
    let cli_install_refuse = common::poe2lab_cmd()
        .args([
            "export",
            &bad_target_path.display().to_string(),
            "--out",
            &tmp.path().join("cli_inst_rej").display().to_string(),
            "--allow-illegal",
            "--install",
            "--create",
            "--install-dir",
            &cli_install_dir.display().to_string(),
        ])
        .output()
        .expect("run cli export --allow-illegal --install");
    assert!(!cli_install_refuse.status.success());
    assert!(!cli_install_dir.exists());
}

#[test]
fn f11_h23_slug_dotdot_and_windows_reserved_names_containment() {
    for dangerous in [".", "..", "...", "../evil", "../../etc/passwd", "   ", "\0"] {
        let s = sanitize_filename_component(dangerous);
        assert!(!s.is_empty());
        assert_ne!(s, ".");
        assert_ne!(s, "..");
        assert!(!s.contains('/'));
        assert!(!s.contains('\\'));
        assert!(!s.ends_with('.'));
        assert!(!s.ends_with(' '));
    }
    assert_eq!(sanitize_filename_component(".."), "unnamed-build");
    assert_eq!(sanitize_filename_component("."), "unnamed-build");
    assert_eq!(sanitize_filename_component("foo. "), "foo");
    assert_eq!(sanitize_filename_component("foo..."), "foo");
    assert_eq!(
        sanitize_filename_component("my-v1.0-build"),
        "my-v1.0-build"
    );

    for reserved in [
        "CON", "con", "PRN", "AUX", "NUL", "COM1", "com9", "LPT1", "lpt9", "NUL.txt", "CON. ",
    ] {
        let sanitized = sanitize_filename_component(reserved);
        let stem = sanitized
            .split('.')
            .next()
            .unwrap_or(&sanitized)
            .to_ascii_uppercase();
        assert!(
            !matches!(
                stem.as_str(),
                "CON"
                    | "PRN"
                    | "AUX"
                    | "NUL"
                    | "COM1"
                    | "COM2"
                    | "COM3"
                    | "COM4"
                    | "COM5"
                    | "COM6"
                    | "COM7"
                    | "COM8"
                    | "COM9"
                    | "LPT1"
                    | "LPT2"
                    | "LPT3"
                    | "LPT4"
                    | "LPT5"
                    | "LPT6"
                    | "LPT7"
                    | "LPT8"
                    | "LPT9"
            ),
            "reserved name `{reserved}` was not neutralized: `{sanitized}`"
        );
        assert!(!sanitized.ends_with('.'));
        assert!(!sanitized.ends_with(' '));
    }

    let tmp = tempdir().expect("tempdir");
    let (_iso_dir, iso_paths) = common::create_temp_workspace();

    let mut base_spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    for dangerous_slug in ["..", "CON"] {
        base_spec.meta.slug = dangerous_slug.to_string();
        let spec_file = tmp
            .path()
            .join(format!("spec_{}.toml", dangerous_slug.replace('.', "dot")));
        fs::write(&spec_file, base_spec.to_toml_string().unwrap()).expect("write spec");

        let report = run_export(
            &iso_paths,
            &spec_file.display().to_string(),
            &ExportOptions {
                milestones: Some(vec!["endgame".to_string()]),
                ..ExportOptions::default()
            },
        )
        .expect("export with dangerous slug should contain cleanly");

        let builds_root = iso_paths.root.join("builds");
        let out_dir = PathBuf::from(&report.out_dir);
        assert!(
            out_dir.starts_with(&builds_root),
            "slug `{dangerous_slug}` escaped builds root! out_dir={}",
            out_dir.display()
        );
        assert!(
            !iso_paths.root.join("export").exists(),
            "must never write to <root>/export via slug traversal"
        );
        assert!(Path::new(&report.share_code_path).starts_with(&out_dir));
        for sf in &report.staged_files {
            assert!(Path::new(&sf.path).starts_with(&out_dir));
            assert!(!sf.filename.starts_with('.'));
        }
    }
}

#[test]
fn f11_m15_allocation_order_prefix_fidelity_and_bfs_fallback() {
    let db = common::open_db();
    let index = shared_export_index();
    let graph = common::shared_graph();
    let milestones = common::shared_milestones();
    let guardrails = common::shared_guardrails();
    let starter = common::shared_starter_profiles();
    let balanced = guardrails.get("balanced").expect("balanced");
    let act1 = milestones.get("act1").expect("act1");

    let mut spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    let shadow_start = graph.class("Shadow").expect("Shadow class").start_node_id;
    let allocated_set0_pool: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&nid| {
            graph
                .node(nid)
                .is_some_and(|n| n.ascendancy_id.is_none() && !n.is_start_node())
        })
        .collect();

    let mut start_nbrs: Vec<u32> = graph
        .neighbors(shadow_start)
        .iter()
        .copied()
        .filter(|nid| allocated_set0_pool.contains(nid))
        .collect();
    start_nbrs.sort_unstable();
    assert!(
        start_nbrs.len() >= 2,
        "shadow fixture must use at least 2 start neighbors"
    );
    let branch_b_root = start_nbrs[0];
    let branch_a_root = start_nbrs[1];

    let mut branch_a: Vec<u32> = vec![branch_a_root];
    let mut visited_a: BTreeSet<u32> = BTreeSet::from([shadow_start, branch_a_root, branch_b_root]);
    while branch_a.len() < 20 {
        let next = branch_a
            .iter()
            .flat_map(|&u| graph.neighbors(u).iter().copied())
            .find(|nid| allocated_set0_pool.contains(nid) && !visited_a.contains(nid));
        let Some(nid) = next else { break };
        visited_a.insert(nid);
        branch_a.push(nid);
    }
    assert!(branch_a.len() >= 19, "expected >=19 nodes along branch A");

    let act1_ctx =
        MilestoneStageContext::full(act1, balanced, starter, graph, Some(index), &db, false);
    spec.tree.allocation_order = branch_a.clone();
    let ordered_stage = derive_milestone_variant(&spec, None, &act1_ctx, 0)
        .expect("derive act1 with allocation_order");
    assert!(ordered_stage.tree_validation.legal);
    let ordered_paid: Vec<u32> = ordered_stage
        .spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&id| !graph.node(id).is_some_and(|n| n.is_free))
        .collect();
    assert_eq!(
        ordered_paid,
        branch_a[..19],
        "act1 Set-0 paid prefix must follow allocation_order strictly instead of BFS halo"
    );
    assert!(ordered_stage.spec.tree.nodes.contains(&34570));
    assert!(!ordered_stage.spec.tree.nodes.contains(&48343));
    assert!(!ordered_stage.spec.tree.nodes.contains(&branch_b_root));

    spec.tree.allocation_order = branch_a[..6].to_vec();
    let partial_stage = derive_milestone_variant(&spec, None, &act1_ctx, 0)
        .expect("derive act1 with partial allocation_order");
    assert!(partial_stage.tree_validation.legal);
    let partial_paid: Vec<u32> = partial_stage
        .spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&id| !graph.node(id).is_some_and(|n| n.is_free))
        .collect();
    assert_eq!(partial_paid.len(), 19);
    assert_eq!(
        &partial_paid[..6],
        &branch_a[..6],
        "partial allocation_order must be consumed first"
    );
    assert!(
        partial_paid[6..].contains(&branch_b_root),
        "BFS fallback after consuming partial allocation_order should pick closer start neighbor branch_b_root"
    );

    spec.tree.allocation_order.clear();
    let bfs_stage = derive_milestone_variant(&spec, None, &act1_ctx, 0)
        .expect("derive act1 with empty allocation_order");
    assert!(bfs_stage.tree_validation.legal);
    assert!(bfs_stage.spec.tree.nodes.contains(&branch_b_root));
}

#[test]
fn staged_ascendancy_points_finish_the_first_planned_notable() {
    let db = common::open_db();
    let graph = common::shared_graph();
    let guardrails = common::shared_guardrails();
    let act2_ctx = MilestoneStageContext::full(
        common::shared_milestones().get("act2").expect("act2"),
        guardrails.get("balanced").expect("balanced"),
        common::shared_starter_profiles(),
        graph,
        Some(shared_export_index()),
        &db,
        false,
    );
    let mut spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    let main_nodes: Vec<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&nid| graph.node(nid).is_some_and(|n| n.ascendancy_id.is_none()))
        .collect();

    for (planned, expected) in [
        (
            [56451, 38263, 30803, 52001, 36668, 58418],
            BTreeSet::from([56451, 38263]),
        ),
        (
            [30803, 36668, 56451, 52001, 58418, 38263],
            BTreeSet::from([30803, 52001]),
        ),
    ] {
        spec.tree.nodes = main_nodes.iter().copied().chain(planned).collect();
        let staged = derive_milestone_variant(&spec, None, &act2_ctx, 0).expect("derive act2");
        assert!(staged.tree_validation.legal);
        let ascendancy: BTreeSet<u32> = staged
            .spec
            .tree
            .nodes
            .iter()
            .copied()
            .filter(|&nid| graph.node(nid).is_some_and(|n| n.ascendancy_id.is_some()))
            .collect();
        assert_eq!(ascendancy, expected, "planned order {planned:?}");
    }
}

#[test]
fn f11_m15_clipboard_helmet_ring_magic_flask_formatting_and_base_matching() {
    let index = shared_export_index();
    let graph = common::shared_graph();

    let mut spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");

    let helmet_raw = fs::read_to_string(common::fixture_path("items/rare_helmet_upgrade.txt"))
        .expect("read helmet");
    let ring_raw = fs::read_to_string(common::fixture_path("items/rare_ring_clipboard.txt"))
        .expect("read ring");

    let magic_flask_raw = r#"Item Class: Life Flasks
Rarity: Magic
Bubbling Ultimate Life Flask of the Brewer
--------
Quality: +20% (augmented)
Recovers 2061 (augmented) Life over 4.20 Seconds
Consumes 10 (augmented) of 75 Charges on use
Currently has 75 Charges
--------
Requirements:
Level: 60
--------
Item Level: 75
--------
50% of Recovery applied Instantly
Gains 0.25 Charges per Second
"#;

    let magic_ring_raw = r#"Item Class: Rings
Rarity: Magic
Sanguine Prismatic Ring of Resistance
--------
Requires: Level 35
--------
Item Level: 81
--------
+10% to all Elemental Resistances (implicit)
--------
+55 to maximum Life
+20% to Fire Resistance
"#;

    let enchanted_amulet_raw = r#"Item Class: Amulets
Rarity: Rare
Dusk Pendant
Solar Amulet
--------
Requirements:
Level: 30
--------
Item Level: 80
--------
Allocates Stormcharged (enchant)
--------
+15 to Spirit (implicit)
--------
+85 to maximum Life
"#;

    let unique_frenzy_flask_raw = r#"Item Class: Life Flasks
Rarity: Unique
Blood of the Warrior
Gargantuan Life Flask
--------
Recovers 1500 Life over 3.00 Seconds
Consumes 10 of 60 Charges on use
Currently has 60 Charges
--------
Consumes Frenzy Charges on use
"#;

    let bogus_magic_raw = r#"Item Class: Rings
Rarity: Magic
Bogus Ringing Bell
--------
Item Level: 10
--------
+5 to Strength
"#;

    spec.items = vec![
        common::make_item("helm", Some("Helmet"), &helmet_raw),
        common::make_item("ring1", Some("Ring 1"), &ring_raw),
        common::make_item("ring2", Some("Ring 2"), magic_ring_raw),
        common::make_item("amulet", Some("Amulet"), enchanted_amulet_raw),
        common::make_item("flask1", Some("Flask 1"), magic_flask_raw),
        common::make_item("flask2", Some("Flask 2"), unique_frenzy_flask_raw),
        common::make_item("belt", Some("Belt"), bogus_magic_raw),
    ];
    spec.tree.jewels.clear();
    spec.runes.clear();

    let ser = serialize_ggg_build(
        &spec,
        graph,
        index,
        &SerializeBuildOptions::for_milestone("Clipboard Format Test".to_string(), None),
    )
    .expect("serialize clipboard items");

    let unknown_bases: Vec<&str> = ser
        .warnings
        .iter()
        .filter(|w| w.code == ExportWarningCode::UnknownItemBase)
        .filter_map(|w| w.entity_id.as_deref())
        .collect();
    assert_eq!(
        unknown_bases,
        vec!["Bogus Ringing Bell"],
        "only non-word-bounded bogus magic item should emit UnknownItemBase, got {unknown_bases:?}"
    );
    assert_eq!(
        index.resolve_magic_base("Bubbling Ultimate Life Flask of the Brewer"),
        Some("ultimate life flask")
    );
    assert_eq!(
        index.resolve_magic_base("Sanguine Prismatic Ring of Resistance"),
        Some("prismatic ring")
    );
    assert_eq!(index.resolve_magic_base("Bogus Ringing Bell"), None);

    let slots = ser.build.inventory_slots.as_ref().expect("slots");
    let find_text = |inv_id: &str, sx: u32| -> &str {
        slots
            .iter()
            .find(|s| s.inventory_id == inv_id && s.slot_x.unwrap_or(0) == sx)
            .and_then(|s| s.additional_text.as_deref())
            .expect("slot additional_text")
    };

    let helm_txt = find_text("Helm1", 0);
    for forbidden in [
        "Item Class:",
        "Quality:",
        "Evasion Rating:",
        "Energy Shield:",
        "Requires:",
        "Item Level:",
    ] {
        assert!(
            !helm_txt.contains(forbidden),
            "helmet leaked `{forbidden}`:\n{helm_txt}"
        );
    }
    assert!(helm_txt.contains("<rgb(136, 136, 255)>{+140 to maximum Life}"));
    assert!(helm_txt.contains("<rgb(136, 136, 255)>{+32 to Intelligence}"));
    assert_valid_poe2_markup_braces(helm_txt);

    let ring1_txt = find_text("Ring1", 0);
    assert!(!ring1_txt.contains("(implicit)"));
    assert!(!ring1_txt.contains("Requires:"));
    assert!(!ring1_txt.contains("Item Level:"));
    assert!(ring1_txt.contains("<rgb(184, 218, 241)>{<i>{+10% to all Elemental Resistances}}"));
    assert!(ring1_txt.contains("<rgb(136, 136, 255)>{16% increased Cast Speed}"));
    assert_valid_poe2_markup_braces(ring1_txt);

    let amulet_txt = find_text("Amulet1", 0);
    assert!(!amulet_txt.contains("Requirements:"));
    assert!(!amulet_txt.contains("Level: 30"));
    assert!(!amulet_txt.contains("(enchant)"));
    assert!(amulet_txt.contains("<rgb(184, 218, 241)>{<i>{Allocates Stormcharged}}"));
    assert!(amulet_txt.contains("<rgb(184, 218, 241)>{<i>{+15 to Spirit}}"));
    assert!(amulet_txt.contains("<rgb(136, 136, 255)>{+85 to maximum Life}"));
    assert_valid_poe2_markup_braces(amulet_txt);

    let flask1_txt = find_text("Flask1", 0);
    for forbidden in [
        "Recovers 2061",
        "Consumes 10",
        "Currently has 75",
        "Requirements:",
        "Level: 60",
        "Item Level:",
        "Quality:",
    ] {
        assert!(
            !flask1_txt.contains(forbidden),
            "magic flask leaked `{forbidden}`:\n{flask1_txt}"
        );
    }
    assert!(flask1_txt.contains("<rgb(136, 136, 255)>{50% of Recovery applied Instantly}"));
    assert!(flask1_txt.contains("<rgb(136, 136, 255)>{Gains 0.25 Charges per Second}"));
    assert_valid_poe2_markup_braces(flask1_txt);

    let flask2_txt = find_text("Flask1", 1);
    assert!(!flask2_txt.contains("Recovers 1500"));
    assert!(flask2_txt.contains("<rgb(136, 136, 255)>{Consumes Frenzy Charges on use}"));
    assert_valid_poe2_markup_braces(flask2_txt);

    assert!(
        index
            .resolve_base("NORMAL", "Superior Ultimate Life Flask")
            .is_some()
    );
}

#[test]
fn f11_m16_unified_level_interval_retains_act1_arc_respecs_sorts_canonically_and_dedups_warnings() {
    let paths = common::workspace_paths();
    let graph = common::shared_graph();
    let index = shared_export_index();
    let tmp = tempdir().expect("tempdir");

    let spec_dir = tmp.path().join("unified-arc");
    fs::create_dir_all(&spec_dir).expect("mkdir spec_dir");
    let mut base_spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");
    base_spec.skills.push(common::make_group(
        "boss",
        vec![1],
        false,
        "CoC Meta",
        vec![common::make_gem(
            "Metadata/Items/Gems/SkillGemCastOnCritical",
            20,
        )],
    ));
    let base_path = spec_dir.join("spec.toml");
    fs::write(&base_path, base_spec.to_toml_string().unwrap()).expect("write base spec");

    let shadow_start = graph.class("Shadow").expect("Shadow").start_node_id;
    let base_nodes: BTreeSet<u32> = base_spec.tree.nodes.iter().copied().collect();
    let mut parent_map: BTreeMap<u32, u32> = BTreeMap::new();
    let mut queue = std::collections::VecDeque::from([shadow_start]);
    let mut visited = BTreeSet::from([shadow_start]);
    let mut found_pair: Option<(u32, u32)> = None;
    'bfs: while let Some(u) = queue.pop_front() {
        for &cand in graph.neighbors(u) {
            if u != shadow_start
                && !base_nodes.contains(&cand)
                && graph.node(cand).is_some_and(|n| {
                    n.ascendancy_id.is_none()
                        && !n.is_start_node()
                        && !n.is_blighted
                        && !n.is_unallocatable()
                        && !n.is_generic_attribute
                        && !n.is_multiple_choice_variant
                        && !n.is_multiple_choice_option
                        && !n.is_jewel_socket
                        && n.unlock_constraint_nodes.is_empty()
                        && n.unlock_constraint_ascendancy.is_none()
                        && n.variant_requirement.is_none()
                })
            {
                found_pair = Some((u, cand));
                break 'bfs;
            }
            if base_nodes.contains(&cand)
                && visited.insert(cand)
                && graph.node(cand).is_some_and(|n| {
                    n.ascendancy_id.is_none()
                        && !n.is_start_node()
                        && !n.is_generic_attribute
                        && !n.is_multiple_choice_variant
                })
            {
                parent_map.insert(cand, u);
                queue.push_back(cand);
            }
        }
    }
    let (anchor, act1_only_node) =
        found_pair.expect("unused Shadow main-tree branch for respec test");
    let mut act1_nodes = vec![act1_only_node];
    let mut cur = anchor;
    while cur != shadow_start {
        act1_nodes.push(cur);
        cur = parent_map[&cur];
    }
    act1_nodes.reverse();
    let act1_nodes_str = act1_nodes
        .iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(", ");

    let act1_override = format!(
        r#"
[tree]
nodes = [{act1_nodes_str}]
weapon_set_1 = []
weapon_set_2 = []
weapon_set_3 = []
attributes = {{ str = [], dex = [], int = [] }}
variants = {{}}
jewels = {{}}

[[skills]]
role = "clear_primary"
sets = [1]
full_dps = true
label = "Act 1 Arc"
gems = [
  {{ id = "Metadata/Items/Gems/SkillGemArc", level = 5, quality = 0 }},
  {{ id = "Metadata/Items/Gems/SupportGemControlledDestruction", level = 1, quality = 0 }},
]

[[skills]]
role = "boss"
sets = [1]
full_dps = false
label = "CoC Meta"
gems = [
  {{ id = "Metadata/Items/Gems/SkillGemCastOnCritical", level = 5, quality = 0 }},
]
"#
    );
    fs::write(spec_dir.join("spec.act1.toml"), act1_override).expect("write spec.act1.toml");

    let out_dir = tmp.path().join("unified_out");
    let report = run_export(
        &paths,
        &base_path.display().to_string(),
        &ExportOptions {
            out_dir: Some(out_dir),
            milestones: Some(vec![
                "endgame".to_string(),
                "act3".to_string(),
                "act1".to_string(),
            ]),
            staging_mode: StagingMode::UnifiedLevelInterval,
            link: Some("https://example.invalid/shadow-infiltrator".to_string()),
            ..ExportOptions::default()
        },
    )
    .expect("unified export with spec.act1.toml should succeed");

    assert_eq!(report.staged_files.len(), 1);
    let raw = fs::read_to_string(&report.staged_files[0].path).expect("read unified .build");
    let build = validate_ggg_build_json(&raw).expect("valid GGG .build");
    let raw_val: JsonValue = serde_json::from_str(&raw).expect("parse json");
    assert_strict_ggg_v1_json_keys(&raw_val);
    assert_eq!(
        build.link.as_deref(),
        Some("https://example.invalid/shadow-infiltrator")
    );

    let skills = build.skills.as_ref().expect("skills");
    let arc = skills
        .iter()
        .filter_map(|s| s.as_object())
        .find(|s| s.id == "Metadata/Items/Gems/SkillGemArc")
        .expect("Act 1 leveling skill Arc must be retained in unified .build");
    assert_eq!(
        arc.level_interval,
        Some([1, 16]),
        "spec.act1.toml without character.level must default to level 16 (interval [1, 16])"
    );

    let fireball = skills
        .iter()
        .filter_map(|s| s.as_object())
        .find(|s| s.id == "Metadata/Items/Gem/SkillGemFireball")
        .expect("Endgame skill Fireball must be present");
    assert_eq!(fireball.level_interval, Some([17, 100]));

    let act1_only_str_id = index.passives[&act1_only_node].string_id.as_str();
    let passives = build.passives.as_ref().expect("passives");
    assert!(passives.iter().all(|p| p.level_interval().is_some()));
    assert!(
        passives
            .iter()
            .any(|p| p.level_interval() == Some([1, 100]))
    );
    assert!(passives.iter().any(|p| {
        p.level_interval()
            .is_some_and(|[lo, hi]| lo > 1 && hi == 100)
    }));
    let act1_passive = passives
        .iter()
        .filter_map(|p| p.as_object())
        .find(|p| p.id == act1_only_str_id)
        .expect("respecced Act 1 passive must be retained in unified passives");
    assert_eq!(act1_passive.level_interval, Some([1, 16]));

    let slots = build.inventory_slots.as_ref().expect("inventory_slots");
    let slot_intervals: BTreeSet<[u8; 2]> = slots.iter().filter_map(|s| s.level_interval).collect();
    assert_eq!(
        slot_intervals,
        BTreeSet::from([[1, 16], [17, 40], [41, 100]]),
        "canonical milestone sorting & defaulted override level must yield [1,16], [17,40], [41,100]"
    );

    let per_ms_out = tmp.path().join("per_ms_check_out");
    let per_ms_report = run_export(
        &paths,
        &base_path.display().to_string(),
        &ExportOptions {
            out_dir: Some(per_ms_out),
            milestones: Some(vec![
                "endgame".to_string(),
                "act3".to_string(),
                "act1".to_string(),
            ]),
            staging_mode: StagingMode::PerMilestone,
            ..ExportOptions::default()
        },
    )
    .expect("per-milestone export should succeed");
    assert_eq!(per_ms_report.staged_files.len(), 3);
    assert!(matches!(
        per_ms_report.staged_files[0].source,
        MilestoneVariantSource::OverrideFile(_)
    ));
    assert!(matches!(
        per_ms_report.staged_files[1].source,
        MilestoneVariantSource::DerivedPrefix
    ));
    assert!(matches!(
        per_ms_report.staged_files[2].source,
        MilestoneVariantSource::TargetSpec
    ));
    let per_ms_coc_warnings = per_ms_report
        .warnings
        .iter()
        .filter(|w| {
            w.code == ExportWarningCode::MetaGemUnsupported
                && w.entity_id.as_deref() == Some("Metadata/Items/Gems/SkillGemCastOnCritical")
        })
        .count();
    assert_eq!(per_ms_coc_warnings, 2);
    assert_eq!(
        per_ms_report.staged_files[1].spirit_disabled,
        vec!["Cast on Critical"]
    );
    let ms_order: Vec<&str> = per_ms_report
        .staged_files
        .iter()
        .map(|f| f.milestone.as_str())
        .collect();
    assert_eq!(ms_order, vec!["act1", "act3", "endgame"]);

    let unified_coc_warnings = report
        .warnings
        .iter()
        .filter(|w| {
            w.code == ExportWarningCode::MetaGemUnsupported
                && w.entity_id.as_deref() == Some("Metadata/Items/Gems/SkillGemCastOnCritical")
        })
        .count();
    assert_eq!(
        unified_coc_warnings, 1,
        "shared warning across 2 stages must be deduplicated to 1, got {unified_coc_warnings}"
    );

    let partial_dir = tmp.path().join("unified-arc-partial");
    fs::create_dir_all(&partial_dir).expect("mkdir partial_dir");
    let partial_base = partial_dir.join("spec.toml");
    fs::write(&partial_base, base_spec.to_toml_string().unwrap()).expect("write partial base");
    fs::write(
        partial_dir.join("spec.act1.toml"),
        "[[skills]]\nrole = \"clear_primary\"\nsets = [1]\nfull_dps = true\ngems = [{ id = \"Metadata/Items/Gems/SkillGemArc\", level = 5, quality = 0 }]\n",
    )
    .expect("write partial act1 override");
    fs::write(
        partial_dir.join("spec.act3.toml"),
        "[meta]\ndescription = \"Custom Act 3 override description\"\n\n[character]\nlevel = 38\n",
    )
    .expect("write act3 level override");
    let partial_out = tmp.path().join("partial_unified_out");
    let partial_report = run_export(
        &paths,
        &partial_base.display().to_string(),
        &ExportOptions {
            out_dir: Some(partial_out),
            milestones: Some(vec![
                "endgame".to_string(),
                "act3".to_string(),
                "act1".to_string(),
            ]),
            staging_mode: StagingMode::UnifiedLevelInterval,
            ..ExportOptions::default()
        },
    )
    .expect("partial spec.act1.toml without [character] or [tree] must derive legal Act 1 prefix");
    assert!(partial_report.staged_files[0].tree_legal);
    let partial_raw =
        fs::read_to_string(&partial_report.staged_files[0].path).expect("read partial");
    let partial_build =
        validate_ggg_build_json(&partial_raw).expect("valid partial unified .build");
    assert!(
        partial_build
            .skills
            .as_ref()
            .expect("skills")
            .iter()
            .filter_map(|s| s.as_object())
            .any(|s| s.id == "Metadata/Items/Gems/SkillGemArc" && s.level_interval == Some([1, 16])),
        "partial spec.act1.toml must retain Arc at [1, 16]"
    );
    let partial_slot_intervals: BTreeSet<[u8; 2]> = partial_build
        .inventory_slots
        .as_ref()
        .expect("partial inventory_slots")
        .iter()
        .filter_map(|s| s.level_interval)
        .collect();
    assert_eq!(
        partial_slot_intervals,
        BTreeSet::from([[1, 16], [17, 38], [39, 100]]),
        "explicit spec.act3.toml level = 38 must yield [1,16], [17,38], [39,100]"
    );
}

#[test]
fn f11_l4_meta_gem_sibling_warning_main_active_skill_and_note_markup_preservation() {
    let index = shared_export_index();
    let graph = common::shared_graph();

    let mut spec = common::load_fixture_spec("regress/shadow_infiltrator_endgame.toml");

    spec.skills = vec![
        common::make_group(
            "boss",
            vec![1],
            false,
            "CoC Meta Group",
            vec![
                common::make_gem("Metadata/Items/Gems/SkillGemCastOnCritical", 20),
                common::make_gem("Metadata/Items/Gem/SkillGemFireball", 20),
            ],
        ),
        SkillGroup {
            role: "clear_primary".to_string(),
            enabled: true,
            sets: vec![1],
            full_dps: true,
            label: Some("Unknown Skip Preserves Index".to_string()),
            slot: None,
            source: None,
            group_count: None,
            main_active_skill: 2,
            gems: vec![
                common::make_gem("Metadata/Items/Gems/SkillGemCompletelyBogusActive", 20),
                GemSpec {
                    id: "Metadata/Items/Gems/SkillGemArc".to_string(),
                    level: 20,
                    quality: 0,
                    enabled: true,
                    note: Some("Swap for <red>{Boss} <i>{phase} {stray}".to_string()),
                    ..Default::default()
                },
                common::make_gem("Metadata/Items/Gem/SkillGemFireball", 20),
            ],
        },
        common::make_group(
            "boss",
            vec![1],
            false,
            "Primary Unknown No Promote",
            vec![
                common::make_gem("Metadata/Items/Gems/SkillGemBogusPrimary", 20),
                common::make_gem("Metadata/Items/Gems/SkillGemIceNova", 20),
            ],
        ),
    ];

    spec.items[0].note =
        Some("Look for <b>{+3 Fire} and <rgb(255, 128, 0)>{Cast Speed} {stray}".to_string());

    let ser = serialize_ggg_build(
        &spec,
        graph,
        index,
        &SerializeBuildOptions::for_milestone("L4 Regression Check".to_string(), None),
    )
    .expect("serialize L4");

    assert!(
        ser.warnings.iter().any(|w| {
            w.code == ExportWarningCode::MetaGemUnsupported
                && w.dropped
                && w.entity_id.as_deref() == Some("Metadata/Items/Gems/SkillGemCastOnCritical")
        }),
        "expected MetaGemUnsupported warning for Cast on Critical"
    );
    assert!(
        ser.warnings.iter().any(|w| {
            w.code == ExportWarningCode::MetaGemUnsupported
                && w.dropped
                && w.entity_id.as_deref() == Some("Metadata/Items/Gem/SkillGemFireball")
        }),
        "expected explicit MetaGemUnsupported warning for dropped sibling Fireball in CoC Meta Group"
    );

    let skills = ser.build.skills.as_ref().expect("skills");
    assert_eq!(skills.len(), 1);
    let arc_skill = skills[0].as_object().expect("arc skill object");
    assert_eq!(arc_skill.id, "Metadata/Items/Gems/SkillGemArc");
    assert_eq!(
        arc_skill.additional_text.as_deref(),
        Some("Swap for <red>{Boss} <i>{phase} stray")
    );
    assert_valid_poe2_markup_braces(arc_skill.additional_text.as_deref().unwrap());

    assert!(
        ser.warnings.iter().any(|w| {
            w.code == ExportWarningCode::UnknownGemId
                && w.dropped
                && w.entity_id.as_deref() == Some("Metadata/Items/Gems/SkillGemIceNova")
        }),
        "expected explicit warning when sibling IceNova is dropped because primary active gem was unknown"
    );

    let w1_text = ser
        .build
        .inventory_slots
        .as_ref()
        .expect("slots")
        .iter()
        .find(|s| s.inventory_id == "Weapon1")
        .and_then(|s| s.additional_text.as_deref())
        .expect("Weapon1 additional_text");
    assert!(
        w1_text.contains("<i>{Look for <b>{+3 Fire} and <rgb(255, 128, 0)>{Cast Speed} stray}"),
        "item note valid PoE 2 markup tags should be preserved inside <i>{{...}}:\n{w1_text}"
    );
    assert_valid_poe2_markup_braces(w1_text);

    assert_eq!(
        sanitize_note_preserving_markup("<b>{<i>{Nested} ok} {stray} <u>{unclosed"),
        "<b>{<i>{Nested} ok} stray <u>unclosed"
    );
}

#[test]
fn audit_export_strips_disabled_mods_and_preserves_prefix_suffix_lines() {
    let item = poe2lab::buildspec::ItemSpec {
        key: "export-mod-clean-ring".to_string(),
        slot: Some("Ring 1".to_string()),
        active: true,
        build_enabler: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        mod_ranges: Default::default(),
        raw: "Rarity: RARE\nVortex Loop\nRuby Ring\nImplicits: 1\n{enchant}+20% to Fire Resistance\n{prefix}+60 to maximum Life\n{disabled}+9999 to maximum Life\n{suffix}+30% to Cold Resistance\n".to_string(),
    };
    let text = poe2lab::export::format_item_additional_text(&item, &[]);
    assert!(text.contains("+60 to maximum Life"), "text={text}");
    assert!(text.contains("+30% to Cold Resistance"), "text={text}");
    assert!(!text.contains("+9999"), "disabled mod leaked: {text}");
    assert!(!text.contains("{prefix}"), "raw prefix tag leaked: {text}");
    assert!(!text.contains("{suffix}"), "raw suffix tag leaked: {text}");
    assert_valid_poe2_markup_braces(&text);
}

#[test]
fn parse_item_text_decrements_remaining_implicits_for_disabled_implicit_lines() {
    let make_ring = |raw: &str| poe2lab::buildspec::ItemSpec {
        key: "disabled-implicit-ring".to_string(),
        slot: Some("Ring 1".to_string()),
        active: true,
        build_enabler: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        mod_ranges: Default::default(),
        raw: raw.to_string(),
    };

    let two_imp = make_ring(
        "Rarity: RARE\nVortex Loop\nRuby Ring\nImplicits: 2\n{ Implicit Modifier \"Resistance\" }\n{disabled}+20% to Fire Resistance\n+25% to Cold Resistance\n+60 to maximum Life\n",
    );
    let text_two = format_item_additional_text(&two_imp, &[]);
    assert!(!text_two.contains("+20% to Fire Resistance"), "{text_two}");
    assert!(
        text_two.contains("<rgb(184, 218, 241)>{<i>{+25% to Cold Resistance}}"),
        "second implicit must remain implicit after disabled first implicit + header: {text_two}"
    );
    assert!(
        text_two.contains("<rgb(136, 136, 255)>{+60 to maximum Life}"),
        "first explicit mod must not shift into implicits: {text_two}"
    );
    assert_valid_poe2_markup_braces(&text_two);

    let one_imp = make_ring(
        "Rarity: RARE\nVortex Loop\nRuby Ring\nImplicits: 1\n{disabled}+20% to Fire Resistance\n+60 to maximum Life\n",
    );
    let text_one = format_item_additional_text(&one_imp, &[]);
    assert!(!text_one.contains("+20% to Fire Resistance"), "{text_one}");
    assert!(
        text_one.contains("<rgb(136, 136, 255)>{+60 to maximum Life}"),
        "explicit mod after sole disabled implicit must remain explicit: {text_one}"
    );
    assert_valid_poe2_markup_braces(&text_one);
}

/// The title of the first rule that matches `item` in an area of level `area`, which is the one the
/// game applies, and whether that rule shows the item.
fn filter_verdict<'a>(filter: &'a str, item: &[(&str, &str)], area: u32) -> (&'a str, bool) {
    let area = area.to_string();
    let value = |key: &str| match key {
        "AreaLevel" | "ItemLevel" => area.as_str(),
        _ => item.iter().find(|(k, _)| *k == key).map_or("0", |(_, v)| v),
    };
    let rank = |v: &str| {
        let rarity = ["Normal", "Magic", "Rare", "Unique"]
            .iter()
            .position(|r| *r == v);
        rarity.unwrap_or_else(|| v.parse().unwrap_or(0))
    };
    let matches = |line: &str| {
        let (key, rest) = line.trim().split_once(' ').expect("keyword and arguments");
        let have = value(key);
        match key {
            "BaseType" | "Class" => rest
                .split('"')
                .skip(1)
                .step_by(2)
                .any(|name| have == name || (!rest.starts_with("==") && have.contains(name))),
            _ if key.starts_with("Set") || key.starts_with("Play") => true,
            "MinimapIcon" | "DisableDropSound" => true,
            _ => {
                let (op, want) = rest.split_once(' ').unwrap_or(("==", rest));
                let (have, want) = (rank(have), rank(want));
                match op {
                    "<" => have < want,
                    "<=" => have <= want,
                    ">=" => have >= want,
                    _ => have == want,
                }
            }
        }
    };
    filter
        .split("\n\n")
        .filter_map(|block| block.trim().strip_prefix("# "))
        .filter_map(|block| {
            let mut lines = block.lines();
            let title = lines.next()?;
            let shown = match lines.next()? {
                "Show" => true,
                "Hide" => false,
                _ => return None,
            };
            lines.all(matches).then_some((title, shown))
        })
        .next()
        .expect("every item matches a rule")
}

#[test]
fn build_loot_filter_and_live_notes_export_produce_valid_outputs() {
    use poe2lab::export::{
        FilterExportOptions, FilterInput, FilterStrictness, LiveBuildNotes, LootTiers,
        apply_live_notes_to_build, build_ggg_build, generate_build_filter,
        run_filter_export_with_db, validate_filter_syntax, validate_ggg_build,
        validate_ggg_build_json,
    };
    use poe2lab::optimizer::GearTarget;

    let paths = common::workspace_paths();
    let db = common::open_db();
    let index = shared_export_index();
    let graph = common::shared_graph();
    let fixture = common::fixture_path("regress/shadow_infiltrator_endgame.toml");
    let loaded = poe2lab::buildspec::load_buildspec_input(
        &fixture.display().to_string(),
        Some("endgame"),
        Some(&paths),
    )
    .expect("load shadow fixture");

    let tiers = LootTiers::load_from_workspace(&paths).expect("loot tiers");
    let generate = |level: u8, targets: &[GearTarget], strictness: FilterStrictness| {
        let filter = generate_build_filter(&FilterInput {
            spec: &loaded.spec,
            db: &db,
            tiers: &tiers,
            slug: "shadow-test",
            level,
            milestone: "act2",
            gear_targets: targets,
            strictness,
        })
        .expect("generate build filter");
        validate_filter_syntax(&filter.filter_text).expect("valid .filter syntax");
        filter
    };
    let target: GearTarget = serde_json::from_value(serde_json::json!({
        "slot": "Boots", "item_type": "Boots", "any_base": false, "affixes": [],
        "base": { "name": "Embossed Boots", "req_level": 16 }, "drop_affix_count": 3,
        "drop": { "dps_gain_pct": 0.0, "ehp_gain_pct": 10.0, "score": 10.0 }, "upgrade": true,
        "pickups": [
            { "name": "Embossed Boots", "req_level": 16, "magic": true },
            { "name": "Threaded Shoes", "req_level": 16, "magic": false }
        ]
    }))
    .expect("gear target");
    let measured = generate(20, std::slice::from_ref(&target), FilterStrictness::Regular);
    assert!(!measured.weapon_types.is_empty());
    assert!(!measured.armour_archetypes.is_empty());

    let boots = |base, rarity, area| {
        let item = [("Class", "Boots"), ("BaseType", base), ("Rarity", rarity)];
        filter_verdict(&measured.filter_text, &item, area)
    };
    let beats_worn = ("Rare Armour That Beat Yours", true);
    assert_eq!(boots("Embossed Boots", "Rare", 20), beats_worn);
    assert_eq!(boots("Threaded Shoes", "Rare", 20), beats_worn);
    assert_ne!(boots("Threaded Shoes", "Rare", 50), beats_worn);
    assert_eq!(
        boots("Embossed Boots", "Magic", 20).0,
        "Magic Armour That Beat Yours"
    );
    assert_eq!(boots("Threaded Shoes", "Magic", 20).0, "Other Magic Gear");
    assert_eq!(
        boots("Embossed Boots", "Normal", 20).0,
        "Plain Bases to Craft On"
    );
    assert!(boots("Threaded Shoes", "Normal", 5).1);
    assert!(!boots("Threaded Shoes", "Normal", 20).1);
    assert!(!boots("Threaded Shoes", "Magic", 70).1);
    assert!(boots("Threaded Shoes", "Rare", 70).1);
    let old_flask = |quality| {
        let item = [
            ("Class", "Life Flasks"),
            ("BaseType", "Medium Life Flask"),
            ("Quality", quality),
        ];
        filter_verdict(&measured.filter_text, &item, 30)
    };
    assert_eq!(old_flask("0"), ("Outgrown Flasks", false));
    assert_eq!(old_flask("5"), ("Salvage for Scraps and Shards", true));

    let plan_only = generate(74, &[], FilterStrictness::Strict);
    let relaxed = generate(74, &[], FilterStrictness::Relaxed);
    let plain_staff = [
        ("Class", "Staves"),
        ("BaseType", "Ashen Staff"),
        ("Rarity", "Rare"),
    ];
    assert!(!filter_verdict(&plan_only.filter_text, &plain_staff, 80).1);
    assert!(filter_verdict(&relaxed.filter_text, &plain_staff, 80).1);

    let currency = |base| [("Class", "Stackable Currency"), ("BaseType", base)];
    let skill_gem = |level| {
        [
            ("Class", "Uncut Skill Gems"),
            ("BaseType", "Uncut Skill Gem"),
            ("GemLevel", level),
        ]
    };
    let waystone = |tier| [("Class", "Waystones"), ("WaystoneTier", tier)];
    for filter in [&plan_only, &relaxed, &measured] {
        let verdict = |item: &[(&str, &str)], area| {
            let (title, shown) = filter_verdict(&filter.filter_text, item, area);
            assert!(shown, "{item:?} must never be hidden");
            title
        };
        assert_ne!(
            verdict(&currency("Mirror of Kalandra"), 30),
            verdict(&currency("Scroll of Wisdom"), 30)
        );
        assert_eq!(
            verdict(&skill_gem("7"), 25),
            "Uncut Gems for the Area You Are In"
        );
        assert_eq!(verdict(&skill_gem("7"), 40), "Outgrown Uncut Gems");
        assert_ne!(verdict(&waystone("5"), 69), verdict(&waystone("5"), 70));
        assert_eq!(verdict(&waystone("15"), 82), verdict(&waystone("5"), 69));
        assert_eq!(
            verdict(
                &[("Class", "Added Next Patch"), ("BaseType", "New Item")],
                70
            ),
            "Items This Filter Does Not Know"
        );
    }

    for broken in [
        "Show\n    Class == \"Shields\"\n",
        "Show\n    PlayAlertSound 17 300\n",
        "Show\n    BaseType == \"Gold\n",
        "Show\n    SetFontSize 45\n\nShow\n    Rarity == Rare\n",
    ] {
        assert!(validate_filter_syntax(broken).is_err(), "{broken}");
    }

    let tmp = tempdir().expect("tempdir");
    let install_dir = tmp.path().join("poe2_filters");
    let opts = FilterExportOptions {
        out_dir: Some(tmp.path().join("out")),
        milestone: Some("early-maps".to_string()),
        level_override: Some(74),
        install: true,
        create: true,
        install_dir: Some(install_dir.clone()),
        gear_targets: Vec::new(),
        strictness: FilterStrictness::Regular,
    };
    let report = run_filter_export_with_db(
        &paths,
        &loaded.spec,
        &db,
        "shadow-test",
        74,
        "early-maps",
        &opts,
    )
    .expect("run filter export");
    assert_eq!(report.filename, "poe2lab_shadow-test.filter");
    assert!(Path::new(&report.output_path).is_file());
    let installed = report.installed_path.expect("installed_path");
    assert!(Path::new(&installed).is_file());

    let (mut build, _) = build_ggg_build(
        &loaded.spec,
        graph,
        index,
        &SerializeBuildOptions::for_milestone(
            "Shadow Live".to_string(),
            Some("early-maps".to_string()),
        ),
    )
    .expect("build_ggg_build");
    let first_passive_id = build
        .passives
        .as_ref()
        .and_then(|p| p.first())
        .map(|p| p.id().to_string())
        .expect("first passive id");
    let first_skill_id = build
        .skills
        .as_ref()
        .and_then(|s| s.first())
        .map(|s| s.id().to_string())
        .expect("first skill id");

    apply_live_notes_to_build(
        &mut build,
        &LiveBuildNotes {
            current_level: 74,
            current_milestone: "early-maps".to_string(),
            next_passives: vec![(first_passive_id.clone(), "Next Key Node".to_string())],
            unlocked_gems: vec![(first_skill_id.clone(), "Main Skill".to_string())],
            survivability_gaps: vec!["Chaos Resist -10% (>= 35%)".to_string()],
        },
    );
    validate_ggg_build(&build).expect("live notes build valid");
    let rendered = serde_json::to_string_pretty(&build).expect("serialize live notes build");
    validate_ggg_build_json(&rendered).expect("strict GGG v1 JSON valid");
    assert!(
        build
            .description
            .as_deref()
            .is_some_and(|d| d.contains("Lv 74") && d.contains("Chaos Resist")),
        "description={:?}",
        build.description
    );
    assert!(build.passives.as_ref().unwrap().iter().any(|p| {
        p.id() == first_passive_id
            && p.additional_text()
                .is_some_and(|t| t.contains("NEXT PASSIVE #1"))
    }));
    assert!(
        build
            .skills
            .as_ref()
            .unwrap()
            .iter()
            .any(|s| s.id() == first_skill_id
                && matches!(s, poe2lab::export::BuildSkillEntry::Object(o) if o.additional_text.as_deref().is_some_and(|t| t.contains("UNLOCKED"))))
    );
}
