use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use poe2lab::buildspec::{
    BuildSpec, GemSpec, ItemSpec, MilestoneContext, SkillGroup, buildspec_to_xml,
    decode_share_code, xml_to_buildspec,
};
use poe2lab::config::WorkspacePaths;
use poe2lab::db::{IndexDb, default_db_path};
use poe2lab::export::{
    Build, BuildPassiveEntry, ExportIndex, ExportOptions, ExportReport, ExportWarningCode,
    InstallError, InstallPathSource, MilestoneVariantSource, SerializeBuildOptions, StagingMode,
    derive_milestone_variant, format_item_additional_text, load_config_build_planner_dir,
    normalize_install_path, pure_windows_to_wsl_path, resolve_milestones_to_stage, run_export,
    serialize_ggg_build, strip_braces, validate_ggg_build_json,
};
use poe2lab::guardrails::{GuardrailsFile, MilestonesFile, StarterGearProfileFile};
use poe2lab::pob::PobSupervisor;
use poe2lab::tree::PassiveGraph;
use serde::Deserialize;
use serde_json::Value as JsonValue;
use tempfile::tempdir;

fn workspace_paths() -> WorkspacePaths {
    WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("workspace root should discover vendor.lock")
}

fn fixture_path(rel: &str) -> PathBuf {
    workspace_paths().root.join("tests").join("fixtures").join(rel)
}

fn load_export_context(
    paths: &WorkspacePaths,
) -> (
    IndexDb,
    ExportIndex,
    PassiveGraph,
    MilestonesFile,
    GuardrailsFile,
    StarterGearProfileFile,
) {
    let db = IndexDb::open_readonly(&default_db_path(paths))
        .expect("data/poe2.db must exist (run `poe2lab ingest` if missing)");
    let export_index = ExportIndex::load(&db).expect("load ExportIndex");
    let graph = PassiveGraph::load_from_workspace(paths).expect("load PassiveGraph");
    let milestones = MilestonesFile::load_from_workspace(paths).expect("load milestones.toml");
    let guardrails = GuardrailsFile::load_from_workspace(paths).expect("load guardrails.toml");
    let starter = StarterGearProfileFile::load_from_workspace(paths).expect("load starter_gear.toml");
    (db, export_index, graph, milestones, guardrails, starter)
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

// ---------------------------------------------------------------------------
// 1. Strict §2.6 Schema Validation & Markup Tests
// ---------------------------------------------------------------------------

#[test]
fn strict_ggg_schema_rejects_unknown_fields_and_invalid_ranges() {
    // Reject unknown root field.
    let bad_root = r#"{"name": "Test", "extra_field": 123}"#;
    assert!(validate_ggg_build_json(bad_root).is_err());

    // Reject unknown BuildPassive field.
    let bad_passive = r#"{"name": "Test", "passives": [{"id": "six704", "bogus": true}]}"#;
    assert!(validate_ggg_build_json(bad_passive).is_err());

    // Reject unknown BuildSkill / BuildSupport / BuildInventorySlot fields.
    let bad_skill = r#"{"name": "Test", "skills": [{"id": "g", "group_role": "boss"}]}"#;
    assert!(validate_ggg_build_json(bad_skill).is_err());

    let bad_sup = r#"{"name": "Test", "skills": [{"id": "g", "support_skills": [{"id": "s", "level": 1}]}]}"#;
    assert!(validate_ggg_build_json(bad_sup).is_err());

    let bad_slot = r#"{"name": "Test", "inventory_slots": [{"inventory_id": "Weapon1", "slot": "Weapon 1"}]}"#;
    assert!(validate_ggg_build_json(bad_slot).is_err());

    // Reject weapon_set > 2.
    let bad_ws = r#"{"name": "Test", "passives": [{"id": "projectiles21_", "weapon_set": 3}]}"#;
    assert!(validate_ggg_build_json(bad_ws).is_err());

    // Reject inverted or >100 level_interval.
    let bad_interval = r#"{"name": "Test", "passives": [{"id": "six704", "level_interval": [50, 20]}]}"#;
    assert!(validate_ggg_build_json(bad_interval).is_err());
    let bad_interval_hi = r#"{"name": "Test", "passives": [{"id": "six704", "level_interval": [1, 101]}]}"#;
    assert!(validate_ggg_build_json(bad_interval_hi).is_err());

    // Existing M0 spike fixtures: 01 and 03 conform strictly; 02 intentionally tests weapon_set=3 (Q3).
    let spike1 = fs::read_to_string(fixture_path("build_spike/01_level_interval_and_overrides.build"))
        .expect("read spike 01");
    let parsed1 = validate_ggg_build_json(&spike1).expect("spike 01 conforms to §2.6");
    assert_eq!(parsed1.ascendancy.as_deref(), Some("Shadow1"));

    let spike2 = fs::read_to_string(fixture_path("build_spike/02_weapon_sets_and_set3.build"))
        .expect("read spike 02");
    assert!(
        validate_ggg_build_json(&spike2).is_err(),
        "spike 02 has weapon_set=3 which violates §2.6 range 0..=2"
    );

    let spike3 = fs::read_to_string(fixture_path("build_spike/03_unknown_id_and_no_class_start.build"))
        .expect("read spike 03");
    validate_ggg_build_json(&spike3).expect("spike 03 JSON shape conforms to §2.6");
}

#[test]
fn passive_notes_and_item_markup_preserve_choices_and_strip_stray_braces() {
    let paths = workspace_paths();
    let (_db, index, graph, _ms, _gr, _sg) = load_export_context(&paths);

    let mut spec = BuildSpec::from_file(&fixture_path("regress/shadow_infiltrator_endgame.toml"))
        .expect("load shadow fixture");

    // Inject stray braces & PoB2 internal tags into a custom item and gem note.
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
        &graph,
        &index,
        &SerializeBuildOptions::for_milestone("Shadow Markup Check".to_string(), None),
    )
    .expect("serialize shadow");

    let json_val: JsonValue = serde_json::from_str(&serialized.json).expect("valid json");
    assert_strict_ggg_v1_json_keys(&json_val);

    let passives = serialized.build.passives.as_ref().expect("passives");
    let passive_by_id: BTreeMap<&str, &BuildPassiveEntry> =
        passives.iter().map(|p| (p.id(), p)).collect();

    // Generic attribute choices (4203=Str, 11604=Dex, 31950=Int) written into additional_text.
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

    // Variant choice on node 42151 (The Grand Heist -> effect 15108).
    let variant_id = index.passives[&42151].string_id.as_str();
    let variant_text = passive_by_id[variant_id]
        .additional_text()
        .expect("variant node 42151 must carry additional_text");
    assert!(variant_text.contains("Variant: <b>{"));
    assert_valid_poe2_markup_braces(variant_text);

    // Jewel socket recommendation on node 32671 (jewel-sapphire-1).
    let socket_id = index.passives[&32671].string_id.as_str();
    let socket_text = passive_by_id[socket_id]
        .additional_text()
        .expect("jewel socket 32671 must carry additional_text");
    assert!(socket_text.contains("<b>{Jewel:}"));
    assert!(socket_text.contains("Dread Eye"));
    assert!(socket_text.contains("Sapphire"));
    assert!(socket_text.contains("14% increased Spell Damage"));
    assert_valid_poe2_markup_braces(socket_text);

    // Wand item note & mod lines: markup tags valid, zero stray braces, PoB2 internal tags stripped.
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

    // Every single passive and inventory_slot additional_text has valid balanced markup braces.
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

    // Gem note had stray braces stripped.
    let skill0 = serialized.build.skills.as_ref().expect("skills")[0]
        .as_object()
        .expect("skill0 object");
    assert_eq!(skill0.additional_text.as_deref(), Some("Swap for Boss fight"));

    // Standalone helper sanity check.
    assert_eq!(strip_braces("a{b}c{d"), "abcd");
    let item_with_runes = ItemSpec {
        key: "helm".to_string(),
        slot: Some("Helmet".to_string()),
        raw: "Rarity: RARE\nTest Helm\nGrinning Mask\nImplicits: 0\n+50 to maximum Life\n"
            .to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    };
    let formatted_with_rune =
        format_item_additional_text(&item_with_runes, &["Desert Rune".to_string()]);
    assert!(formatted_with_rune.contains("<i>{Rune: Desert Rune}"));
    assert_valid_poe2_markup_braces(&formatted_with_rune);
}

// ---------------------------------------------------------------------------
// 2. Structured Warnings Tests (Meta Gems, WS3, Extra Charms, Unknown IDs)
// ---------------------------------------------------------------------------

#[test]
fn structured_warnings_fire_for_meta_gems_ws3_extra_charms_and_unknown_ids() {
    let paths = workspace_paths();
    let (_db, index, graph, _ms, _gr, _sg) = load_export_context(&paths);

    let mut spec = BuildSpec::from_file(&fixture_path("regress/duelist_maa_triset.toml"))
        .expect("load duelist fixture");

    // 1. Add a Meta gem group (Cast on Critical + Fireball) — unsupported in GGG .build v1.
    spec.skills.push(SkillGroup {
        role: "boss".to_string(),
        enabled: true,
        sets: vec![1],
        full_dps: false,
        label: Some("CoC Meta Group".to_string()),
        slot: None,
        source: None,
        group_count: None,
        main_active_skill: 1,
        gems: vec![
            GemSpec {
                id: "Metadata/Items/Gems/SkillGemCastOnCritical".to_string(),
                level: 20,
                quality: 0,
                enabled: true,
                variant_id: None,
                count: None,
                skill_part: None,
                skill_stage_count: None,
                note: None,
            },
            GemSpec {
                id: "Metadata/Items/Gem/SkillGemFireball".to_string(),
                level: 20,
                quality: 0,
                enabled: true,
                variant_id: None,
                count: None,
                skill_part: None,
                skill_stage_count: None,
                note: None,
            },
        ],
    });

    // 2. Add a group containing an unknown gem ID AND a PoB2 table key (`pob_id`) that should
    // normalize to its canonical GGG `gameId`.
    spec.skills[0].gems.push(GemSpec {
        id: "Metadata/Items/Gems/SupportGemCompletelyBogus999".to_string(),
        level: 1,
        quality: 0,
        enabled: true,
        variant_id: None,
        count: None,
        skill_part: None,
        skill_stage_count: None,
        note: None,
    });
    spec.skills[0].gems.push(GemSpec {
        id: "Metadata/Items/Gems/SkillGemControlledDestructionSupport".to_string(),
        level: 1,
        quality: 0,
        enabled: true,
        variant_id: None,
        count: None,
        skill_part: None,
        skill_stage_count: None,
        note: None,
    });

    // 3. Add an unknown passive node ID.
    spec.tree.nodes.push(999_999);

    // 4. Add a charm beyond mapped slots (Charm 4) and an unknown slot + unknown unique/base.
    spec.items.push(ItemSpec {
        key: "charm-4".to_string(),
        slot: Some("Charm 4".to_string()),
        raw: "Rarity: NORMAL\nThawing Charm\nImplicits: 1\nUsed when you become Frozen\n"
            .to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });
    spec.items.push(ItemSpec {
        key: "mystery-slot-item".to_string(),
        slot: Some("Imaginary Pocket".to_string()),
        raw: "Rarity: RARE\nVoid Token\nPrismatic Ring\nImplicits: 0\n+20 to maximum Life\n"
            .to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });
    spec.items.push(ItemSpec {
        key: "mystery-unique".to_string(),
        slot: Some("Ring 3".to_string()),
        raw: "Rarity: UNIQUE\nTotally Unlisted 1.0 Unique\nTotally Unlisted Base\nImplicits: 0\n+10 to Strength\n"
            .to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });

    let serialized = serialize_ggg_build(
        &spec,
        &graph,
        &index,
        &SerializeBuildOptions::for_milestone("Warning Coverage Test".to_string(), Some("early-maps".to_string())),
    )
    .expect("serialization should succeed with structured warnings rather than crashing");

    // Emitted `.build` must still validate strictly under §2.6 (no weapon_set=3, no unknown fields).
    validate_ggg_build_json(&serialized.json).expect("output remains strictly valid §2.6");
    let json_val: JsonValue = serde_json::from_str(&serialized.json).expect("parse json");
    assert_strict_ggg_v1_json_keys(&json_val);

    let codes: Vec<ExportWarningCode> = serialized.warnings.iter().map(|w| w.code).collect();

    // 5 Weapon Set 3 passive warnings from duelist_maa_triset.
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

    // Meta gem warning fired & Meta skill omitted from `.build`.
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

    // Unknown gem ID warning fired & bogus gem omitted from supports; pob_id normalized to gameId.
    assert!(codes.contains(&ExportWarningCode::UnknownGemId));
    for s in serialized.build.skills.as_ref().expect("skills") {
        assert!(!s.support_ids().contains(&"Metadata/Items/Gems/SupportGemCompletelyBogus999"));
    }
    assert!(
        serialized.build.skills.as_ref().expect("skills")[0]
            .support_ids()
            .contains(&"Metadata/Items/Gems/SupportGemControlledDestruction"),
        "pob_id must resolve to canonical GGG gameId"
    );

    // Unknown passive node ID warning fired & omitted.
    assert!(codes.contains(&ExportWarningCode::UnknownPassiveId));

    // Charm 4 warning fired & omitted.
    assert!(codes.contains(&ExportWarningCode::CharmBeyondMappedSlots));

    // Unknown inventory slot, unknown unique, and unknown item base warnings fired.
    assert!(codes.contains(&ExportWarningCode::UnknownInventorySlot));
    assert!(codes.contains(&ExportWarningCode::UnknownUniqueItem));
    assert!(codes.contains(&ExportWarningCode::UnknownItemBase));

    // Also verify UnknownAscendancyId when ascendancy is invalid.
    let mut bad_asc_spec = spec.clone();
    bad_asc_spec.character.ascendancy = "BogusAscendancy99".to_string();
    let bad_asc_ser = serialize_ggg_build(
        &bad_asc_spec,
        &graph,
        &index,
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

// ---------------------------------------------------------------------------
// 3. Cross-Check Against PoB2's `Modules/BuildExportPoE2.lua`
// ---------------------------------------------------------------------------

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

/// Invoke unmodified `vendor/PathOfBuilding-PoE2/src/Modules/BuildExportPoE2.lua` via the pinned
/// `.runtime/bin/luajit` binary with an explicit `selection` table (read-only; never mutates `vendor/`).
fn probe_pob2_build_export(paths: &WorkspacePaths, xml_path: &Path) -> PobExportProbeResult {
    let lua_code = r#"
_G.print = function(...) end
dofile("HeadlessWrapper.lua")
if main then
    main.disableDevAutoSave = true
    main.saveNewModCache = false
end
local dkjson = require("dkjson")
local BuildExport = require("Modules/BuildExportPoE2")

local xml_path = assert(os.getenv("PROBE_XML_PATH"), "missing PROBE_XML_PATH env")
local f = assert(io.open(xml_path, "r"))
local xml = f:read("*a")
f:close()

loadBuildFromXML(xml, "cross-check")

-- Verify §2.4 caveat: without explicit `selection`, BuildTable returns empty lists.
local empty_tbl = BuildExport.BuildTable(build, { name = "no-selection" }, nil)

local sel = {
    specIndex = build.treeTab.activeSpec,
    skillSetId = build.skillsTab.activeSkillSetId,
    itemSetId = build.itemsTab.activeItemSetId,
}
local tbl = BuildExport.BuildTable(build, { name = "cross-check" }, sel)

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

-- Also separate player-socketed groups (`group.source == nil`) from item/tree auto-generated groups
-- using the exact same activeSkill selection as BuildExportPoE2.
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

io.stdout:write(dkjson.encode({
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
}), "\n")
"#;

    let lua_cpath = format!("{}/?.so;;", paths.luautf8_lib_dir().display());
    let output = Command::new(paths.luajit_bin())
        .arg("-e")
        .arg(lua_code)
        .current_dir(paths.pob2_src_dir())
        .env("PROBE_XML_PATH", xml_path)
        .env("LUA_PATH", "../runtime/lua/?.lua;../runtime/lua/?/init.lua;;")
        .env("LUA_CPATH", lua_cpath)
        .env_remove("REGENERATE_MOD_CACHE")
        .env_remove("CI")
        .output()
        .expect("spawn luajit BuildExportPoE2 probe");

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
    let paths = workspace_paths();
    let (_db, index, graph, milestones, _gr, _sg) = load_export_context(&paths);
    let tmp = tempdir().expect("tempdir");

    // --- Fixture 1: Shadow / Infiltrator Endgame (WS0/WS1/WS2, class overrides, variant, jewel) ---
    {
        let spec = BuildSpec::from_file(&fixture_path("regress/shadow_infiltrator_endgame.toml"))
            .expect("load shadow fixture");
        let ctx = milestones
            .get(&spec.meta.milestone)
            .expect("endgame milestone")
            .to_milestone_context();
        let xml = buildspec_to_xml(&spec, &ctx).expect("render shadow XML");
        let xml_path = tmp.path().join("shadow.xml");
        fs::write(&xml_path, &xml).expect("write shadow XML");

        let pob = probe_pob2_build_export(&paths, &xml_path);
        assert_eq!(pob.no_selection_counts.passives, 0);
        assert_eq!(pob.no_selection_counts.skills, 0);
        assert_eq!(pob.no_selection_counts.inventory_slots, 0);

        let rust_ser = serialize_ggg_build(
            &spec,
            &graph,
            &index,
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
        // Verify Q2 base IDs on Shadow start cluster and Q4 class/ascendancy starts.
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

    // --- Fixture 2: Duelist / Master at Arms (3 weapon sets, Manifold Master 50042, runes) ---
    {
        let spec = BuildSpec::from_file(&fixture_path("regress/duelist_maa_triset.toml"))
            .expect("load duelist fixture");
        let ctx = milestones
            .get(&spec.meta.milestone)
            .expect("early-maps milestone")
            .to_milestone_context();
        let xml = buildspec_to_xml(&spec, &ctx).expect("render duelist XML");
        let xml_path = tmp.path().join("duelist.xml");
        fs::write(&xml_path, &xml).expect("write duelist XML");

        let pob = probe_pob2_build_export(&paths, &xml_path);

        let rust_ser = serialize_ggg_build(
            &spec,
            &graph,
            &index,
            &SerializeBuildOptions::for_milestone("Duelist".to_string(), None),
        )
        .expect("serialize duelist");

        assert_eq!(rust_ser.build.ascendancy, pob.ascendancy);

        // WS0/WS1/WS2 passives must match PoB2's WS0/WS1/WS2 passives 1:1.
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

        // WS3 passives are emitted as structured warnings whose IDs match PoB2's WS3 passives 1:1.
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

        // Helmet rune from `spec.runes` is surfaced in Helm1 additional_text.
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

// ---------------------------------------------------------------------------
// 4. Share-Code Round-Trip Parity & Milestone Prefix Worker Verification
// ---------------------------------------------------------------------------

#[test]
fn share_code_round_trip_and_milestone_prefixes_verify_cleanly_in_pob2_worker() {
    let paths = workspace_paths();
    let (db, index, graph, milestones, guardrails, starter) = load_export_context(&paths);
    let balanced = guardrails.get("balanced").expect("balanced profile");
    let tmp = tempdir().expect("tempdir");

    let mut sup = PobSupervisor::new(
        paths.clone(),
        Duration::from_secs(30),
        Duration::from_secs(30),
    )
    .expect("spawn PobSupervisor");

    for (fixture_rel, active_sets, expected_milestone_count) in [
        (
            "regress/shadow_infiltrator_endgame.toml",
            vec![1u8, 2u8],
            5usize,
        ),
        (
            "regress/duelist_maa_triset.toml",
            vec![1u8, 2u8, 3u8],
            4usize,
        ),
    ] {
        let fpath = fixture_path(fixture_rel);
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

        // Confirm written share code matches report and round-trips through pob2_worker identically.
        let disk_code = fs::read_to_string(&report.share_code_path)
            .expect("read share code file")
            .trim()
            .to_string();
        assert_eq!(disk_code, report.share_code);

        let decoded_xml = decode_share_code(&disk_code).expect("decode exported share code");
        let spec = BuildSpec::from_file(&fpath).expect("load spec");
        let target_ctx = MilestoneContext::for_milestone(&spec.meta.milestone).expect("ctx");
        let direct_xml = buildspec_to_xml(&spec, &target_ctx).expect("render direct XML");
        assert_eq!(decoded_xml, direct_xml, "share code must decode byte-identically");

        // Compare worker evaluation outputs before and after share-code round-trip + XML->Spec->XML.
        let reparsed_spec = xml_to_buildspec(&decoded_xml).expect("parse XML back to BuildSpec");
        let re_rendered_xml =
            buildspec_to_xml(&reparsed_spec, &target_ctx).expect("re-render XML from parsed spec");

        sup.load_xml(&direct_xml).expect("load direct XML");
        let mut direct_evals = Vec::new();
        for &ws in &active_sets {
            direct_evals.push(sup.eval(Some(ws), None).expect("eval direct"));
        }

        sup.load_xml(&decoded_xml).expect("load share-code decoded XML");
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

        // Verify every staged milestone `.build` file: strict schema, legal prefix tree,
        // monotonic Set 0 subset progression, and clean load in `pob2_worker` with 0 drops/warnings.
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

        // Derive every staged milestone spec and load it directly in `pob2_worker` to prove
        // 0 dropped passives, 0 unassigned attributes, 0 unresolved gems, and 0 point warnings.
        let ms_list =
            resolve_milestones_to_stage(&milestones, &spec.meta.milestone, None).expect("ms list");
        for (idx, ms_name) in ms_list.iter().enumerate() {
            let ms_prof = milestones.get(ms_name).expect("ms prof");
            let stage = derive_milestone_variant(
                &spec,
                Some(&fpath),
                ms_prof,
                balanced,
                &starter,
                &graph,
                &index,
                &db,
                true,
                idx,
            )
            .expect("derive milestone");
            assert!(
                stage.tree_validation.legal,
                "{fixture_rel} derived '{ms_name}' must be legal: {:?}",
                stage.tree_validation.violations
            );

            let stage_xml = buildspec_to_xml(&stage.spec, &ms_prof.to_milestone_context())
                .expect("render stage XML");
            let loaded = sup
                .load_xml(&stage_xml)
                .unwrap_or_else(|e| panic!("{fixture_rel} milestone '{ms_name}' failed worker load: {e}"));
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
            // PoB2 reports point overspends with "too many" (unspent WS points say "available").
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

    sup.shutdown().expect("clean worker shutdown");
}

// ---------------------------------------------------------------------------
// 5. Sibling Override & Unified `level_interval` Staging Tests
// ---------------------------------------------------------------------------

#[test]
fn sibling_override_file_and_unified_level_interval_mode_work() {
    let paths = workspace_paths();
    let tmp = tempdir().expect("tempdir");

    // Copy shadow fixture and add a sibling `spec.act3.toml` override file.
    let spec_dir = tmp.path().join("my-shadow");
    fs::create_dir_all(&spec_dir).expect("mkdir spec_dir");
    let base_spec_path = spec_dir.join("spec.toml");
    fs::copy(
        fixture_path("regress/shadow_infiltrator_endgame.toml"),
        &base_spec_path,
    )
    .expect("copy base spec");

    let override_act3 = r#"
[meta]
description = "Custom Act 3 override description"

[character]
level = 38
"#;
    fs::write(spec_dir.join("spec.act3.toml"), override_act3).expect("write act3 override");

    let out_per_ms = tmp.path().join("out_per_ms");
    let report = run_export(
        &paths,
        &base_spec_path.display().to_string(),
        &ExportOptions {
            out_dir: Some(out_per_ms),
            milestones: Some(vec!["act1".to_string(), "act3".to_string(), "endgame".to_string()]),
            ..ExportOptions::default()
        },
    )
    .expect("export with act3 override");

    assert_eq!(report.staged_files.len(), 3);
    assert!(matches!(
        report.staged_files[0].source,
        MilestoneVariantSource::DerivedPrefix
    ));
    assert!(matches!(
        report.staged_files[1].source,
        MilestoneVariantSource::OverrideFile(_)
    ));
    assert_eq!(report.staged_files[1].level, 38);
    assert!(matches!(
        report.staged_files[2].source,
        MilestoneVariantSource::TargetSpec
    ));

    // Also test opt-in UnifiedLevelInterval mode (ready for Q1 confirmation).
    let out_unified = tmp.path().join("out_unified");
    let unified_report = run_export(
        &paths,
        &fixture_path("regress/shadow_infiltrator_endgame.toml")
            .display()
            .to_string(),
        &ExportOptions {
            out_dir: Some(out_unified),
            staging_mode: StagingMode::UnifiedLevelInterval,
            link: Some("https://example.invalid/shadow-infiltrator".to_string()),
            ..ExportOptions::default()
        },
    )
    .expect("export unified");

    assert_eq!(unified_report.staged_files.len(), 1);
    let raw = fs::read_to_string(&unified_report.staged_files[0].path).expect("read unified");
    let parsed = validate_ggg_build_json(&raw).expect("unified .build strictly conforms to §2.6");
    let raw_val: JsonValue = serde_json::from_str(&raw).expect("parse json");
    assert_strict_ggg_v1_json_keys(&raw_val);

    assert_eq!(
        parsed.link.as_deref(),
        Some("https://example.invalid/shadow-infiltrator")
    );
    let passives = parsed.passives.as_ref().expect("passives");
    assert!(passives.iter().all(|p| p.level_interval().is_some()));
    // At least one early passive starts at level 1 and at least one late passive starts > 1.
    assert!(passives.iter().any(|p| p.level_interval() == Some([1, 100])));
    assert!(
        passives
            .iter()
            .any(|p| p.level_interval().is_some_and(|[lo, hi]| lo > 1 && hi == 100))
    );
}

// ---------------------------------------------------------------------------
// 6. Windows `/mnt/c` Path Resolution & Safe `--install` / `--create` Tests
// ---------------------------------------------------------------------------

#[test]
fn install_refuses_missing_directory_without_create_and_succeeds_with_create() {
    let paths = workspace_paths();
    let tmp = tempdir().expect("tempdir");

    // Unit checks on Windows -> WSL `/mnt/<drive>/...` conversion & `poe2lab.toml` config override.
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

    // Verify `poe2lab.toml` config parsing.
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

    // 1. `--install` WITHOUT `--create` MUST refuse and MUST NOT create the directory.
    let err = run_export(
        &paths,
        &fixture_path("regress/shadow_infiltrator_endgame.toml")
            .display()
            .to_string(),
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

    // 2. `--install --create` creates the directory and copies ONLY `.build` files (not `.pob2.txt`).
    let ok_report = run_export(
        &paths,
        &fixture_path("regress/shadow_infiltrator_endgame.toml")
            .display()
            .to_string(),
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
    // Share code `.pob2.txt` stays in export dir, NOT copied into BuildPlanner.
    assert!(
        !missing_planner_dir
            .join("shadow-infiltrator-endgame.pob2.txt")
            .exists()
    );

    // 3. Re-running `--install` WITHOUT `--create` succeeds now that the directory exists.
    let rerun = run_export(
        &paths,
        &fixture_path("regress/shadow_infiltrator_endgame.toml")
            .display()
            .to_string(),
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

    // 4. Target path existing as a regular file fails with InstallError::NotADirectory.
    let regular_file = tmp.path().join("not_a_dir");
    fs::write(&regular_file, "file").expect("write regular file");
    let not_dir_err = run_export(
        &paths,
        &fixture_path("regress/shadow_infiltrator_endgame.toml")
            .display()
            .to_string(),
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

// ---------------------------------------------------------------------------
// 7. End-to-End CLI Test (`poe2lab export ... --json`)
// ---------------------------------------------------------------------------

#[test]
fn cli_export_subcommand_json_and_install_flags_work() {
    let bin = env!("CARGO_BIN_EXE_poe2lab");
    let tmp = tempdir().expect("tempdir");
    let out_dir = tmp.path().join("cli_out");
    let install_dir = tmp.path().join("cli_install_dir");
    let fixture = fixture_path("regress/duelist_maa_triset.toml");

    // 1. Plain export with --out and --json.
    let output = Command::new(bin)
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
    assert_eq!(report.staged_files.len(), 4);
    assert!(Path::new(&report.share_code_path).is_file());
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.code == ExportWarningCode::WeaponSet3Passive)
    );

    // 2. CLI `--install` without `--create` into missing directory fails cleanly.
    let fail_install = Command::new(bin)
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

    // 3. CLI `--install --create` succeeds and populates `install_dir`.
    let ok_install = Command::new(bin)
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
        4
    );

    // 4. Default output directory layout resolves to `<workspace>/builds/<slug>/export/`
    //    (tested inside an isolated temporary workspace linked to repo inputs so `builds/` stays clean).
    let ws_paths = workspace_paths();
    let iso_ws = tmp.path().join("isolated_ws");
    fs::create_dir_all(&iso_ws).expect("mkdir iso_ws");
    for entry in ["vendor.lock", "vendor", "profiles", "data"] {
        std::os::unix::fs::symlink(ws_paths.root.join(entry), iso_ws.join(entry))
            .expect("symlink workspace input");
    }
    let iso_paths = WorkspacePaths::discover(Some(&iso_ws)).expect("discover iso ws");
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
    assert_eq!(PathBuf::from(&default_out_report.out_dir), expected_default_dir);
    assert!(expected_default_dir.join("duelist-maa-triset.pob2.txt").is_file());
    assert!(expected_default_dir.join("duelist-maa-triset_01_act1.build").is_file());
    assert!(expected_default_dir.join("duelist-maa-triset_02_early-maps.build").is_file());

    // 5. Pretty (non-JSON) CLI output also accepts a PoB2 share code directly.
    let share_out = tmp.path().join("share_cli_out");
    let pretty_out = Command::new(bin)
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
