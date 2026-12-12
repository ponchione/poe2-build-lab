use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use poe2lab::buildspec::{
    BuildSpec, BuildSpecError, ConfigValue, MilestoneContext, XmlRenderOptions, buildspec_to_xml,
    buildspec_to_xml_with_options, decode_share_code, encode_share_code, xml_to_buildspec,
};
use poe2lab::config::WorkspacePaths;
use tempfile::tempdir;

/// Real PoE 2 v1.0 Shadow (Infiltrator) spec using verified node IDs and gem gameIds
/// from `vendor/PathOfBuilding-PoE2/src/TreeData/1_0/tree.lua` and `Data/Gems.lua`.
const SHADOW_TOML: &str = r#"
[meta]
slug = "shadow-infiltrator-demo"
milestone = "endgame"
profile = "balanced"
core_mechanics = [
  "gem:Metadata/Items/Gem/SkillGemFireball",
  "passive:42151",
]
author = "poe2lab"

[character]
class = "Shadow"
ascendancy = "Shadow2"
level = 92
main_socket_group = 1
weapon_set = 1

[tree]
nodes = [
  52980, 44343, 55276, 13411, 34136, 29479, 50469, 32701, 26598, 14658,
  57945, 7412, 52803, 45709, 38296,
  56451, 38263, 43555, 42151,
]
weapon_set_1 = [18970]
weapon_set_2 = []
weapon_set_3 = []
attributes = { str = [44343, 55276], dex = [13411, 34136, 29479], int = [50469, 32701, 26598, 14658] }
variants = { 42151 = 15108 }
jewels = { 38296 = "jewel-sapphire-1" }
required = [42151, 38296]

[[skills]]
role = "clear_primary"
sets = [1]
full_dps = true
label = "Main Fireball"
gems = [
  { id = "Metadata/Items/Gem/SkillGemFireball", level = 20, quality = 20 },
  { id = "Metadata/Items/Gems/SupportGemScattershot" },
  { id = "Metadata/Items/Gems/SupportGemMagnifiedEffect" },
]

[[skills]]
role = "boss"
sets = [2]
full_dps = false
label = "Swap Spark"
gems = [
  { id = "Metadata/Items/Gems/SkillGemSpark", level = 19, quality = 10, count = 2 },
  { id = "Metadata/Items/Gems/SupportGemAcceleration", enabled = false },
]

[[items]]
key = "ring-1"
slot = "Ring 1"
raw = """
Rarity: RARE
Fate Coil
Iron Ring
LevelReq: 40
Implicits: 0
+65 to maximum Life
+30% to Fire Resistance
"""

[[items]]
key = "charm-1"
slot = "Charm 1"
active = true
note = "Freeze answer"
raw = """
Rarity: MAGIC
Thawing Charm
LevelReq: 12
Implicits: 0
Used when you become Frozen
"""

[[items]]
key = "jewel-sapphire-1"
raw = """
Rarity: RARE
Dread Eye
Sapphire
Implicits: 0
12% increased Spell Damage
+10 to Intelligence
"""

[starter_gear]
priorities = ["maximum Life", "elemental resistances", "attributes"]

[objective]
clear_dps_floor = 25000

[[answers]]
ailment = "freeze"
kind = "charm"
item = "charm-1"

[config]
"questAct 2Valley of the TitansMedallion" = "30% increased Charm Charges Gained\n\t+1 Charm Slot"

[[uptime_claims]]
var = "conditionEnemyShocked"
value = true
source = { kind = "gem", id = "Metadata/Items/Gems/SkillGemSpark" }
uptime = 0.85

[[uptime_claims]]
var = "multiplierWitheredStackCount"
value = 5
source = { kind = "passive", id = "42151" }
uptime = 0.9
"#;

/// Real PoE 2 v1.0 Duelist (Master at Arms) JSON spec exercising all 3 weapon sets
/// (with Manifold Master node 50042) and runes.
const DUELIST_JSON: &str = r#"{
  "meta": {
    "slug": "duelist-maa-triset",
    "milestone": "early-maps",
    "profile": "balanced",
    "core_mechanics": ["passive:50042", "gem:Metadata/Items/Gems/SkillGemLightningArrow"]
  },
  "character": {
    "class": "Duelist",
    "ascendancy": "Duelist1",
    "level": 78,
    "main_socket_group": 2,
    "weapon_set": 2
  },
  "tree": {
    "nodes": [59915, 7741, 34463, 50042],
    "weapon_set_1": [97],
    "weapon_set_2": [2455],
    "weapon_set_3": [42500],
    "attributes": {
      "str": [7741],
      "dex": [42500],
      "int": []
    },
    "variants": {},
    "jewels": {},
    "required": [50042]
  },
  "skills": [
    {
      "role": "clear_primary",
      "sets": [1, 3],
      "full_dps": true,
      "gems": [
        { "id": "Metadata/Items/Gems/SkillGemLightningArrow", "level": 18, "quality": 0 },
        { "id": "Metadata/Items/Gems/SupportGemMartialTempo" }
      ]
    },
    {
      "role": "boss",
      "sets": [2],
      "full_dps": true,
      "gems": [
        { "id": "Metadata/Items/Gems/SkillGemLeapSlam", "level": 18, "quality": 10 }
      ]
    }
  ],
  "items": [
    {
      "key": "helm-1",
      "slot": "Helmet",
      "variant": 1,
      "raw": "Rarity: RARE\nEagle Crest\nIron Hat\nLevelReq: 10\nImplicits: 0\n+40 to maximum Life"
    }
  ],
  "runes": {
    "Helmet Rune #1": "Desert Rune"
  },
  "starter_gear": {
    "priorities": ["maximum Life", "armour", "elemental resistances"]
  },
  "objective": {
    "clear_dps_floor": 18000
  },
  "answers": [
    { "ailment": "bleed", "kind": "charm", "item": "charm-bleed" }
  ],
  "uptime_claims": [
    {
      "var": "conditionEnemyBleeding",
      "value": true,
      "source": { "kind": "gem", "id": "Metadata/Items/Gems/SkillGemLeapSlam" },
      "uptime": 1.0
    }
  ]
}"#;

#[test]
fn parses_shadow_toml_and_duelist_json_specs() {
    let shadow = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse Shadow TOML");
    assert_eq!(shadow.meta.slug, "shadow-infiltrator-demo");
    assert_eq!(shadow.meta.milestone, "endgame");
    assert_eq!(shadow.character.class, "Shadow");
    assert_eq!(shadow.character.ascendancy, "Shadow2");
    assert_eq!(shadow.character.level, 92);
    assert_eq!(shadow.tree.weapon_set_1, vec![18970]);
    assert_eq!(shadow.tree.variants.get(&42151), Some(&15108));
    assert_eq!(
        shadow.tree.jewels.get(&38296).map(String::as_str),
        Some("jewel-sapphire-1")
    );
    assert_eq!(shadow.skills.len(), 2);
    // Support gem without explicit level/quality defaults to level 1, quality 0.
    assert_eq!(shadow.skills[0].gems[1].level, 1);
    assert_eq!(shadow.skills[0].gems[1].quality, 0);
    assert!(shadow.skills[0].gems[1].enabled);
    assert!(!shadow.skills[1].gems[1].enabled);
    assert_eq!(shadow.skills[1].gems[0].count, Some(2));
    assert_eq!(shadow.items.len(), 3);
    assert!(shadow.items[1].active);
    assert_eq!(shadow.items[2].slot, None);
    assert_eq!(shadow.answers.len(), 1);
    assert_eq!(shadow.uptime_claims.len(), 2);

    // TOML -> JSON -> BuildSpec round-trip preserves everything including u32 map keys.
    let shadow_json = shadow.to_json_string().expect("serialize shadow JSON");
    let shadow_from_json = BuildSpec::from_json_str(&shadow_json).expect("parse shadow JSON");
    assert_eq!(shadow, shadow_from_json);

    let duelist = BuildSpec::from_json_str(DUELIST_JSON).expect("parse Duelist JSON");
    assert_eq!(duelist.character.class, "Duelist");
    assert_eq!(duelist.character.ascendancy, "Duelist1");
    assert_eq!(duelist.character.level, 78);
    assert_eq!(duelist.character.main_socket_group, 2);
    assert_eq!(duelist.character.weapon_set, 2);
    assert_eq!(duelist.tree.weapon_set_1, vec![97]);
    assert_eq!(duelist.tree.weapon_set_2, vec![2455]);
    assert_eq!(duelist.tree.weapon_set_3, vec![42500]);
    assert_eq!(duelist.skills[0].sets, vec![1, 3]);
    assert_eq!(duelist.skills[1].sets, vec![2]);
    assert_eq!(
        duelist.runes.get("Helmet Rune #1").map(String::as_str),
        Some("Desert Rune")
    );

    // JSON -> TOML -> BuildSpec round-trip.
    let duelist_toml = duelist.to_toml_string().expect("serialize duelist TOML");
    let duelist_from_toml = BuildSpec::from_toml_str(&duelist_toml).expect("parse duelist TOML");
    assert_eq!(duelist, duelist_from_toml);
}

#[test]
fn milestone_contexts_match_spec_6_5_and_render_explicit_config() {
    let act1 = MilestoneContext::for_milestone("act1").expect("act1");
    assert_eq!(act1.level, 16);
    assert_eq!(act1.act, 1);
    assert_eq!(act1.quest_weapon_set_points, 4);
    assert_eq!(act1.resistance_penalty, 0);
    assert_eq!(act1.enemy_is_boss, "Boss");
    assert_eq!(act1.quest_rewards.values().filter(|&&v| v).count(), 3);
    assert_eq!(act1.quest_rewards.values().filter(|&&v| !v).count(), 6);

    let act3 = MilestoneContext::for_milestone("act3").expect("act3");
    assert_eq!(act3.level, 40);
    assert_eq!(act3.act, 3);
    assert_eq!(act3.quest_weapon_set_points, 12);
    assert_eq!(act3.resistance_penalty, -20);
    assert_eq!(act3.enemy_is_boss, "Boss");
    assert_eq!(act3.quest_rewards.values().filter(|&&v| v).count(), 6);
    assert_eq!(act3.quest_rewards.values().filter(|&&v| !v).count(), 3);

    let act6 = MilestoneContext::for_milestone("act6").expect("act6");
    assert_eq!(act6.level, 62);
    assert_eq!(act6.quest_weapon_set_points, 24);
    assert_eq!(act6.resistance_penalty, -50);
    assert_eq!(act6.enemy_is_boss, "Boss");
    assert!(act6.quest_rewards.values().all(|&v| v));

    let early = MilestoneContext::for_milestone("early-maps").expect("early-maps");
    assert_eq!(early.level, 78);
    assert_eq!(early.resistance_penalty, -60);
    assert_eq!(early.enemy_is_boss, "Boss");

    let endgame = MilestoneContext::for_milestone("endgame").expect("endgame");
    assert_eq!(endgame.level, 92);
    assert_eq!(endgame.resistance_penalty, -60);
    assert_eq!(endgame.enemy_is_boss, "Pinnacle");

    let err = MilestoneContext::for_milestone("act2-invalid").expect_err("unknown milestone");
    assert!(matches!(err, BuildSpecError::UnknownMilestone { .. }));

    // Verify Act 1 XML explicitly disables later-act quest rewards and sets resistancePenalty=0.
    let spec = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse Shadow");
    let xml = buildspec_to_xml(&spec, &act1).expect("render act1 XML");
    assert!(xml.contains(r#"<Input name="resistancePenalty" number="0"/>"#));
    assert!(xml.contains(r#"<Input name="enemyIsBoss" string="Boss"/>"#));
    assert!(xml.contains(r#"<Input name="questAct 1FreythornKing In The Mists" boolean="true"/>"#));
    assert!(xml.contains(r#"<Input name="questAct 3Azak BogIgnagduk" boolean="false"/>"#));
    assert!(xml.contains(r#"<Input name="questInterlude 3Kriar VillageLythara" boolean="false"/>"#));
}

#[test]
fn milestone_override_file_merges_partial_sections_and_explicit_empty_maps() {
    let dir = tempdir().expect("tempdir");
    let base_path = dir.path().join("spec.toml");
    let act1_path = dir.path().join("spec.act1.toml");

    fs::write(&base_path, SHADOW_TOML).expect("write base spec");
    fs::write(
        &act1_path,
        r#"
[character]
ascendancy = ""
level = 16

[tree]
nodes = [52980, 44343]
weapon_set_1 = []
attributes = { str = [44343], dex = [], int = [] }
variants = {}
jewels = {}
"#,
    )
    .expect("write act1 override");

    let merged = BuildSpec::load_with_milestone(&base_path, Some("act1"))
        .expect("load with act1 milestone override");

    assert_eq!(merged.meta.milestone, "act1");
    assert_eq!(merged.meta.slug, "shadow-infiltrator-demo");
    assert_eq!(merged.character.class, "Shadow");
    assert_eq!(merged.character.ascendancy, "");
    assert_eq!(merged.character.level, 16);
    assert_eq!(merged.tree.nodes, vec![52980, 44343]);
    assert!(merged.tree.weapon_set_1.is_empty());
    assert!(merged.tree.variants.is_empty());
    assert!(merged.tree.jewels.is_empty());
    // Un-overridden sections stay from base.
    assert_eq!(merged.skills.len(), 2);
    assert_eq!(merged.starter_gear.priorities.len(), 3);
    assert_eq!(merged.objective.clear_dps_floor, 25000.0);
}

#[test]
fn xml_writer_produces_valid_pob2_structure_and_required_attributes() {
    let shadow = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse Shadow");
    let ctx = MilestoneContext::for_milestone("endgame").expect("endgame");
    let xml = buildspec_to_xml(&shadow, &ctx).expect("render Shadow XML");

    assert!(xml.contains("<PathOfBuilding2>"));
    assert!(xml.contains("</PathOfBuilding2>"));
    assert!(xml.contains(r#"targetVersion="0_1""#));
    assert!(xml.contains(r#"className="Shadow""#));
    assert!(xml.contains(r#"ascendClassName="Infiltrator""#));
    assert!(xml.contains(r#"level="92""#));
    assert!(xml.contains(r#"characterLevelAutoMode="false""#));

    // <Spec> carries treeVersion, classInternalId, ascendancyInternalId, and nodes including weapon set & starts.
    assert!(xml.contains(r#"treeVersion="1_0""#));
    assert!(xml.contains(r#"classInternalId="4""#));
    assert!(xml.contains(r#"ascendancyInternalId="Shadow2""#));
    assert!(xml.contains(r#"<WeaponSet1 nodes="18970"/>"#));
    assert!(!xml.contains("<WeaponSet2"));
    assert!(!xml.contains("<WeaponSet3"));

    // Jewel socket maps nodeId 38296 -> itemId 3 (third item in SHADOW_TOML).
    assert!(xml.contains(r#"<Socket nodeId="38296" itemId="3"/>"#));

    // Overrides always include strNodes, dexNodes, intNodes plus VariantOverride.
    assert!(xml.contains(r#"<VariantOverride nodeId="42151" effectId="15108"/>"#));
    assert!(xml.contains(
        r#"<AttributeOverride strNodes="44343,55276" dexNodes="13411,29479,34136" intNodes="14658,26598,32701,50469"/>"#
    ));

    // Skills and Gems use gemId, weapon-set flags, and includeInFullDPS.
    assert!(xml.contains(r#"set1="true" set2="false" set3="false" includeInFullDPS="true""#));
    assert!(xml.contains(r#"set1="false" set2="true" set3="false" includeInFullDPS="false""#));
    assert!(xml.contains(
        r#"<Gem gemId="Metadata/Items/Gem/SkillGemFireball" level="20" quality="20" enabled="true" count="1"/>"#
    ));
    assert!(xml.contains(
        r#"<Gem gemId="Metadata/Items/Gems/SupportGemScattershot" level="1" quality="0" enabled="true" count="1"/>"#
    ));

    // Items and ItemSet slots.
    assert!(xml.contains(r#"<Slot name="Ring 1" itemId="1"/>"#));
    assert!(xml.contains(r#"<Slot name="Charm 1" itemId="2" active="true" note="Freeze answer"/>"#));
    // Passive jewel should NOT appear as an ItemSet <Slot>.
    assert!(!xml.contains(r#"itemId="3"/>"#) || xml.contains(r#"<Socket nodeId="38296" itemId="3"/>"#));

    // Config carries milestone defaults, explicit config, and uptime claims.
    assert!(xml.contains(r#"<Input name="resistancePenalty" number="-60"/>"#));
    assert!(xml.contains(r#"<Input name="enemyIsBoss" string="Pinnacle"/>"#));
    assert!(xml.contains(r#"<Input name="conditionEnemyShocked" boolean="true"/>"#));
    assert!(xml.contains(r#"<Input name="multiplierWitheredStackCount" number="5"/>"#));

    // PoB2's runtime/lua/xml.lua only decodes lt/gt/amp/apos/quot — ensure no numeric entities like &#10;.
    assert!(
        !xml.contains("&#"),
        "PoB2 runtime/lua/xml.lua cannot decode numeric entities; XML was:\n{xml}"
    );

    // Rendering with apply_uptime_claims=false omits claim inputs while preserving milestone & spec.config.
    let xml_no_claims = buildspec_to_xml_with_options(
        &shadow,
        &ctx,
        XmlRenderOptions {
            apply_uptime_claims: false,
        },
    )
    .expect("render without claims");
    assert!(!xml_no_claims.contains("conditionEnemyShocked"));
    assert!(xml_no_claims.contains("questAct 2Valley of the TitansMedallion"));
    assert!(xml_no_claims.contains(r#"<Input name="resistancePenalty" number="-60"/>"#));
}

#[test]
fn round_trip_buildspec_to_xml_to_buildspec_preserves_shadow_and_duelist() {
    // 1. Shadow with weapon sets, attributes, variant override, jewel socket, skills, items, config.
    let shadow = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse Shadow");
    let ctx_endgame = MilestoneContext::for_milestone("endgame").expect("endgame");
    let shadow_xml = buildspec_to_xml(&shadow, &ctx_endgame).expect("shadow to XML");
    let shadow_parsed = xml_to_buildspec(&shadow_xml).expect("shadow from XML");

    assert_eq!(shadow_parsed.character, shadow.character);

    let mut expected_nodes = shadow.tree.nodes.clone();
    expected_nodes.sort_unstable();
    assert_eq!(shadow_parsed.tree.nodes, expected_nodes);
    assert_eq!(shadow_parsed.tree.weapon_set_1, vec![18970]);
    assert!(shadow_parsed.tree.weapon_set_2.is_empty());
    assert!(shadow_parsed.tree.weapon_set_3.is_empty());

    let mut expected_dex = shadow.tree.attributes.dex.clone();
    expected_dex.sort_unstable();
    let mut expected_int = shadow.tree.attributes.int.clone();
    expected_int.sort_unstable();
    assert_eq!(shadow_parsed.tree.attributes.str, vec![44343, 55276]);
    assert_eq!(shadow_parsed.tree.attributes.dex, expected_dex);
    assert_eq!(shadow_parsed.tree.attributes.int, expected_int);
    assert_eq!(shadow_parsed.tree.variants, shadow.tree.variants);

    // Jewel socket maps 38296 -> key whose item raw matches the original jewel item.
    let jewel_key = shadow_parsed
        .tree
        .jewels
        .get(&38296)
        .expect("socket 38296 present");
    let parsed_jewel = shadow_parsed
        .items
        .iter()
        .find(|i| &i.key == jewel_key)
        .expect("jewel item present");
    assert_eq!(parsed_jewel.slot, None);
    assert!(parsed_jewel.raw.contains("Dread Eye\nSapphire"));

    // Skills (excluding non-XML `role`).
    assert_eq!(shadow_parsed.skills.len(), shadow.skills.len());
    for (orig, rt) in shadow.skills.iter().zip(shadow_parsed.skills.iter()) {
        assert_eq!(rt.enabled, orig.enabled);
        assert_eq!(rt.sets, orig.sets);
        assert_eq!(rt.full_dps, orig.full_dps);
        assert_eq!(rt.label, orig.label);
        assert_eq!(rt.gems, orig.gems);
    }

    // Items by slot & metadata.
    assert_eq!(shadow_parsed.items.len(), 3);
    assert_eq!(shadow_parsed.items[0].slot.as_deref(), Some("Ring 1"));
    assert!(shadow_parsed.items[0].raw.contains("+65 to maximum Life"));
    assert_eq!(shadow_parsed.items[1].slot.as_deref(), Some("Charm 1"));
    assert!(shadow_parsed.items[1].active);
    assert_eq!(
        shadow_parsed.items[1].note.as_deref(),
        Some("Freeze answer")
    );

    // Config contains milestone defaults + explicit config + uptime claims.
    assert_eq!(
        shadow_parsed.config.get("resistancePenalty"),
        Some(&ConfigValue::Int(-60))
    );
    assert_eq!(
        shadow_parsed.config.get("enemyIsBoss"),
        Some(&ConfigValue::String("Pinnacle".to_string()))
    );
    assert_eq!(
        shadow_parsed.config.get("conditionEnemyShocked"),
        Some(&ConfigValue::Bool(true))
    );
    assert_eq!(
        shadow_parsed.config.get("multiplierWitheredStackCount"),
        Some(&ConfigValue::Int(5))
    );
    assert_eq!(
        shadow_parsed
            .config
            .get("questAct 2Valley of the TitansMedallion"),
        Some(&ConfigValue::String(
            "30% increased Charm Charges Gained\n\t+1 Charm Slot".to_string()
        ))
    );

    // Second round-trip is literal structural identity!
    let shadow_xml_2 = buildspec_to_xml(&shadow_parsed, &ctx_endgame).expect("second render");
    let shadow_parsed_2 = xml_to_buildspec(&shadow_xml_2).expect("second parse");
    assert_eq!(shadow_parsed, shadow_parsed_2);

    // 2. Duelist with all 3 weapon sets, runes, and item variant.
    let duelist = BuildSpec::from_json_str(DUELIST_JSON).expect("parse Duelist");
    let ctx_early = MilestoneContext::for_milestone("early-maps").expect("early-maps");
    let duelist_xml = buildspec_to_xml(&duelist, &ctx_early).expect("duelist to XML");
    assert!(duelist_xml.contains(r#"classInternalId="3""#));
    assert!(duelist_xml.contains(r#"ascendancyInternalId="Duelist1""#));
    assert!(duelist_xml.contains(r#"<WeaponSet1 nodes="97"/>"#));
    assert!(duelist_xml.contains(r#"<WeaponSet2 nodes="2455"/>"#));
    assert!(duelist_xml.contains(r#"<WeaponSet3 nodes="42500"/>"#));
    assert!(duelist_xml.contains(r#"<AttributeOverride strNodes="7741" dexNodes="42500" intNodes=""/>"#));

    let duelist_parsed = xml_to_buildspec(&duelist_xml).expect("duelist from XML");
    assert_eq!(duelist_parsed.character, duelist.character);
    assert_eq!(duelist_parsed.tree.nodes, vec![7741, 34463, 50042, 59915]);
    assert_eq!(duelist_parsed.tree.weapon_set_1, vec![97]);
    assert_eq!(duelist_parsed.tree.weapon_set_2, vec![2455]);
    assert_eq!(duelist_parsed.tree.weapon_set_3, vec![42500]);
    assert_eq!(duelist_parsed.tree.attributes, duelist.tree.attributes);
    assert_eq!(duelist_parsed.skills[0].sets, vec![1, 3]);
    assert_eq!(duelist_parsed.skills[1].sets, vec![2]);
    assert_eq!(duelist_parsed.items[0].variant, Some(1));
    assert_eq!(duelist_parsed.runes, duelist.runes);

    let duelist_xml_2 = buildspec_to_xml(&duelist_parsed, &ctx_early).expect("duelist 2nd render");
    let duelist_parsed_2 = xml_to_buildspec(&duelist_xml_2).expect("duelist 2nd parse");
    assert_eq!(duelist_parsed, duelist_parsed_2);
}

#[test]
fn parses_pob2_savedb_style_xml_with_extra_sections_and_active_sets() {
    // Mirrors actual `build:SaveDB()` output with PlayerStat, Placeholder, ModRange,
    // empty Slot itemId="0", removed Skill, indented Item body, and active* selectors.
    let savedb_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
	<Build ascendClassName="Assassin" characterLevelAutoMode="false" className="Shadow" level="85" mainSocketGroup="1" targetVersion="0_1" viewMode="TREE">
		<PlayerStat stat="Life" value="2500"/>
		<Buffs buffList="" combatList="" curseList=""/>
	</Build>
	<Config activeConfigSet="2">
		<ConfigSet id="1" title="Unused">
			<Input name="enemyIsBoss" string="None"/>
		</ConfigSet>
		<ConfigSet id="2" title="Boss">
			<Input name="enemyIsBoss" string="Pinnacle"/>
			<Input name="resistancePenalty" number="-60"/>
			<Placeholder name="enemyLevel" number="82"/>
			<CustomModifierBlock enabled="true" title="Default">
				
			</CustomModifierBlock>
		</ConfigSet>
	</Config>
	<Items activeItemSet="1" showStatDifferences="true" weaponSet="1">
		<Item id="1">
			Rarity: RARE
Test Ring
Iron Ring
LevelReq: 0
Implicits: 0
+50 to maximum Life
			<ModRange id="1" range="0.5"/>
		</Item>
		<ItemSet id="1" title="Default" weaponSet="1">
			<Slot itemId="0" itemPbURL="" name="Weapon 1"/>
			<Slot itemId="1" itemPbURL="" name="Ring 1"/>
			<RuneSlot runeName="None" slotName="Helmet Rune #1"/>
			<RuneSlot runeName="Iron Rune" slotName="Body Armour Rune #1"/>
		</ItemSet>
	</Items>
	<Skills activeSkillSet="1">
		<SkillSet id="1">
			<Skill enabled="true" includeInFullDPS="true" mainActiveSkill="1" set1="true" set2="false" set3="false">
				<Gem count="1" enabled="true" gemId="Metadata/Items/Gem/SkillGemFireball" level="20" nameSpec="Fireball" quality="0"/>
			</Skill>
			<Skill enabled="false" removed="true" set1="true" set2="true" set3="true">
				<Gem count="1" enabled="true" gemId="Metadata/Items/Gems/SkillGemSpark" level="1" quality="0"/>
			</Skill>
			<Skill enabled="true" includeInFullDPS="nil" label="" mainActiveSkill="1" set1="true" set2="true" set3="true" source="Tree:38263">
				<Gem count="1" enabled="true" gemId="Metadata/Items/Gems/SkillGemAscendancyDartTraps" level="20" quality="0"/>
			</Skill>
			<Skill enabled="true" includeInFullDPS="true" mainActiveSkill="1" set1="true" set2="true" set3="true" source="Tree:50000">
				<Gem count="1" enabled="true" gemId="Metadata/Items/Gems/SkillGemAscendancyDartTraps" level="20" quality="0"/>
				<Gem count="1" enabled="true" gemId="Metadata/Items/Gems/SupportGemScattershot" level="1" quality="0"/>
			</Skill>
		</SkillSet>
	</Skills>
	<Tree activeSpec="1">
		<Spec ascendClassId="1" ascendancyInternalId="Shadow1" classId="4" classInternalId="4" masteryEffects="" nodes="5162,18970,44683,52980" secondaryAscendClassId="nil" treeVersion="1_0">
			<URL>https://www.pathofexile.com/passive-skill-tree/AAAABgQBAAAA</URL>
			<WeaponSet1 nodes="18970"/>
			<Sockets/>
			<Overrides>
				<AttributeOverride dexNodes="" intNodes="" strNodes=""/>
			</Overrides>
		</Spec>
	</Tree>
</PathOfBuilding2>
"#;

    let parsed = xml_to_buildspec(savedb_xml).expect("parse SaveDB XML");
    assert_eq!(parsed.character.class, "Shadow");
    assert_eq!(parsed.character.ascendancy, "Shadow1");
    assert_eq!(parsed.character.level, 85);
    // Start nodes 44683 (Shadow) and 5162 (Shadow1) are stripped; 18970 moves to weapon_set_1.
    assert_eq!(parsed.tree.nodes, vec![52980]);
    assert_eq!(parsed.tree.weapon_set_1, vec![18970]);
    // Removed skill group and unmodified auto-generated `source` group are skipped,
    // while customized `source` groups (with supports / FullDPS) are preserved.
    assert_eq!(parsed.skills.len(), 2);
    assert_eq!(
        parsed.skills[0].gems[0].id,
        "Metadata/Items/Gem/SkillGemFireball"
    );
    assert_eq!(parsed.skills[0].gems[0].count, None);
    assert_eq!(parsed.skills[1].source.as_deref(), Some("Tree:50000"));
    assert_eq!(parsed.skills[1].gems.len(), 2);
    assert!(parsed.skills[1].full_dps);
    // Item text is trimmed and empty slots ignored.
    assert_eq!(parsed.items.len(), 1);
    assert_eq!(parsed.items[0].slot.as_deref(), Some("Ring 1"));
    assert_eq!(
        parsed.items[0].raw,
        "Rarity: RARE\nTest Ring\nIron Ring\nLevelReq: 0\nImplicits: 0\n+50 to maximum Life"
    );
    // Only non-"None" runes kept.
    assert_eq!(parsed.runes.len(), 1);
    assert_eq!(
        parsed.runes.get("Body Armour Rune #1").map(String::as_str),
        Some("Iron Rune")
    );
    // Active config set 2 selected and Placeholders ignored.
    assert_eq!(
        parsed.config,
        BTreeMap::from([
            (
                "enemyIsBoss".to_string(),
                ConfigValue::String("Pinnacle".to_string())
            ),
            ("resistancePenalty".to_string(), ConfigValue::Int(-60)),
        ])
    );
}

#[test]
fn share_code_round_trip_is_byte_identical_and_matches_pob2_format() {
    let shadow = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse Shadow");
    let duelist = BuildSpec::from_json_str(DUELIST_JSON).expect("parse Duelist");

    for (spec, milestone) in [(&shadow, "endgame"), (&duelist, "early-maps")] {
        let ctx = MilestoneContext::for_milestone(milestone).expect("milestone");
        let xml = buildspec_to_xml(spec, &ctx).expect("render XML");

        let code = encode_share_code(&xml).expect("encode share code");
        assert!(!code.is_empty());
        // Must use URL-safe alphabet matching ImportTab.lua:136 (+ -> -, / -> _).
        assert!(!code.contains('+'));
        assert!(!code.contains('/'));
        assert!(
            code.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '='))
        );
        // Zlib header byte 0x78 encodes to base64 prefix 'e' (eJ / eN / eF).
        assert!(
            code.starts_with('e'),
            "expected zlib base64 prefix, got: {}",
            &code[..code.len().min(12)]
        );

        let decoded = decode_share_code(&code).expect("decode share code");
        assert_eq!(decoded, xml, "XML -> share_code -> XML must be byte-identical");

        // Also accept wrapped whitespace, unpadded URL-safe, and standard (+/) base64.
        let wrapped = format!("  {}\n{}\t ", &code[..16], &code[16..]);
        assert_eq!(decode_share_code(&wrapped).expect("wrapped"), xml);

        let unpadded = code.trim_end_matches('=');
        assert_eq!(decode_share_code(unpadded).expect("unpadded"), xml);

        let standard_b64 = code.replace('-', "+").replace('_', "/");
        assert_eq!(decode_share_code(&standard_b64).expect("std b64"), xml);
    }
}

#[test]
fn share_code_rejects_corrupt_inputs() {
    assert!(matches!(
        decode_share_code(""),
        Err(BuildSpecError::ShareCodeDecode(_))
    ));
    assert!(matches!(
        decode_share_code("   \n\t "),
        Err(BuildSpecError::ShareCodeDecode(_))
    ));
    assert!(matches!(
        decode_share_code("not!valid*base64"),
        Err(BuildSpecError::ShareCodeDecode(_))
    ));
    assert!(matches!(
        decode_share_code("eJx==="),
        Err(BuildSpecError::ShareCodeDecode(_))
    ));
    // Valid base64, invalid zlib payload.
    assert!(matches!(
        decode_share_code("SGVsbG8gd29ybGQ="),
        Err(BuildSpecError::ShareCodeDecode(_))
    ));
}

#[test]
fn validation_catches_invalid_specs_and_xml() {
    let ctx = MilestoneContext::endgame();

    // Level out of range.
    let mut bad = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse");
    bad.character.level = 0;
    assert!(matches!(
        buildspec_to_xml(&bad, &ctx),
        Err(BuildSpecError::InvalidLevel { level: 0 })
    ));
    bad.character.level = 101;
    assert!(matches!(
        buildspec_to_xml(&bad, &ctx),
        Err(BuildSpecError::InvalidLevel { level: 101 })
    ));

    // Unknown class.
    let mut bad = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse");
    bad.character.class = "Paladin".to_string();
    assert!(matches!(
        buildspec_to_xml(&bad, &ctx),
        Err(BuildSpecError::UnknownClass { .. })
    ));

    // Class / ascendancy mismatch.
    let mut bad = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse");
    bad.character.ascendancy = "Duelist1".to_string();
    assert!(matches!(
        buildspec_to_xml(&bad, &ctx),
        Err(BuildSpecError::AscendancyClassMismatch { .. })
    ));

    // Conflicting node weapon set.
    let mut bad = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse");
    bad.tree.weapon_set_2.push(18970);
    assert!(matches!(
        buildspec_to_xml(&bad, &ctx),
        Err(BuildSpecError::ConflictingNodeWeaponSet {
            node_id: 18970,
            set_a: 1,
            set_b: 2
        })
    ));

    // Conflicting attribute override.
    let mut bad = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse");
    bad.tree.attributes.dex.push(44343);
    assert!(matches!(
        buildspec_to_xml(&bad, &ctx),
        Err(BuildSpecError::ConflictingAttributeOverride { node_id: 44343, .. })
    ));

    // Unknown jewel item key.
    let mut bad = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse");
    bad.tree
        .jewels
        .insert(38296, "does-not-exist".to_string());
    assert!(matches!(
        buildspec_to_xml(&bad, &ctx),
        Err(BuildSpecError::UnknownJewelItemKey { node_id: 38296, .. })
    ));

    // Duplicate item key.
    let mut bad = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse");
    let dup = bad.items[0].clone();
    bad.items.push(dup);
    assert!(matches!(
        buildspec_to_xml(&bad, &ctx),
        Err(BuildSpecError::DuplicateItemKey { .. })
    ));

    // Empty gem id (never write gem by name alone).
    let mut bad = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse");
    bad.skills[0].gems[0].id.clear();
    assert!(matches!(
        buildspec_to_xml(&bad, &ctx),
        Err(BuildSpecError::EmptyGemId)
    ));

    // Invalid skill weapon set.
    let mut bad = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse");
    bad.skills[0].sets = vec![4];
    assert!(matches!(
        buildspec_to_xml(&bad, &ctx),
        Err(BuildSpecError::InvalidWeaponSet { set: 4 })
    ));

    // Wrong XML root.
    assert!(matches!(
        xml_to_buildspec("<PathOfBuilding><Build level=\"90\"/></PathOfBuilding>"),
        Err(BuildSpecError::InvalidXml(_))
    ));
}

#[test]
fn generated_shadow_and_duelist_xml_load_and_savedb_roundtrip_in_pob2() {
    let paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("workspace paths");
    let shadow = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse Shadow");
    let duelist = BuildSpec::from_json_str(DUELIST_JSON).expect("parse Duelist");

    let shadow_xml =
        buildspec_to_xml(&shadow, &MilestoneContext::for_milestone("endgame").expect("endgame"))
            .expect("render Shadow XML");
    let duelist_xml = buildspec_to_xml(
        &duelist,
        &MilestoneContext::for_milestone("early-maps").expect("early-maps"),
    )
    .expect("render Duelist XML");

    // Verify both XML documents load cleanly in unmodified HeadlessWrapper.lua with zero
    // dropped passives, zero nil gemData, exact overrides/jewels/weapon sets, and SaveDB round-trip.
    let lua_script = r#"
local orig_print = print
print = function() end
dofile("HeadlessWrapper.lua")

local input = io.stdin:read("*a")
local sep = "\n===POE2LAB_SPLIT===\n"
local s = input:find(sep, 1, true)
assert(s, "missing split marker")
local shadow_xml = input:sub(1, s - 1)
local duelist_xml = input:sub(s + #sep)

local function check_load(xml, label)
    loadBuildFromXML(xml, label)
    build.calcsTab:BuildOutput()
    assert(not launch.promptMsg, label .. " promptMsg: " .. tostring(launch.promptMsg))
    local nil_gems = 0
    for _, sg in ipairs(build.skillsTab.socketGroupList) do
        for _, g in ipairs(sg.gemList) do
            if not g.gemData then nil_gems = nil_gems + 1 end
        end
    end
    assert(nil_gems == 0, label .. " had nil gemData count=" .. tostring(nil_gems))
    return build:SaveDB(label)
end

-- Check Shadow (Infiltrator)
local shadow_saved = check_load(shadow_xml, "shadow")
assert(build.spec.curClassName == "Shadow", "shadow class mismatch")
assert(build.spec.curAscendClassName == "Infiltrator", "shadow asc mismatch")
assert(build.characterLevel == 92, "shadow level mismatch")
assert(build.spec.nodes[18970].alloc and build.spec.nodes[18970].allocMode == 1, "ws1 node 18970")
assert(build.spec.hashOverrides[42151] and build.spec.hashOverrides[42151].variantEffectId == 15108, "variant 42151")
assert(build.spec.hashOverrides[44343] and build.spec.hashOverrides[44343].dn == "Strength", "attr 44343 str")
assert(build.spec.hashOverrides[13411] and build.spec.hashOverrides[13411].dn == "Dexterity", "attr 13411 dex")
assert(build.spec.hashOverrides[50469] and build.spec.hashOverrides[50469].dn == "Intelligence", "attr 50469 int")
assert(build.spec.jewels[38296] == 3, "jewel socket 38296 expected itemId 3, got " .. tostring(build.spec.jewels[38296]))
assert(build.configTab.input["conditionEnemyShocked"] == true, "uptime claim conditionEnemyShocked")
assert(build.configTab.input["questAct 2Valley of the TitansMedallion"] == "30% increased Charm Charges Gained\n\t+1 Charm Slot", "quest choice newline+tab mismatch")

-- Check Duelist (Master at Arms) with 3 weapon sets
local duelist_saved = check_load(duelist_xml, "duelist")
assert(build.spec.curClassName == "Duelist", "duelist class mismatch")
assert(build.spec.curAscendClassName == "Master at Arms", "duelist asc mismatch")
assert(build.characterLevel == 78, "duelist level mismatch")
assert(build.spec.nodes[97].alloc and build.spec.nodes[97].allocMode == 1, "ws1 node 97")
assert(build.spec.nodes[2455].alloc and build.spec.nodes[2455].allocMode == 2, "ws2 node 2455")
assert(build.spec.nodes[42500].alloc and build.spec.nodes[42500].allocMode == 3, "ws3 node 42500")
assert(build.spec.hashOverrides[7741] and build.spec.hashOverrides[7741].dn == "Strength", "attr 7741 str")
assert(build.spec.hashOverrides[42500] and build.spec.hashOverrides[42500].dn == "Dexterity", "attr 42500 dex")
assert(build.configTab.input["enemyIsBoss"] == "Boss", "early-maps enemyIsBoss")

io.stdout:write(shadow_saved)
io.stdout:write(sep)
io.stdout:write(duelist_saved)
"#;

    let mut child = Command::new(paths.luajit_bin())
        .arg("-e")
        .arg(lua_script)
        .current_dir(paths.pob2_src_dir())
        .env_remove("REGENERATE_MOD_CACHE")
        .env_remove("CI")
        .env("LUA_PATH", "../runtime/lua/?.lua;../runtime/lua/?/init.lua;;")
        .env(
            "LUA_CPATH",
            format!("{}/?.so;;", paths.luautf8_lib_dir().display()),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn luajit");

    {
        let stdin = child.stdin.as_mut().expect("stdin");
        stdin
            .write_all(format!("{shadow_xml}\n===POE2LAB_SPLIT===\n{duelist_xml}").as_bytes())
            .expect("write XMLs to luajit stdin");
    }

    let output = child.wait_with_output().expect("wait for luajit");
    assert!(
        output.status.success(),
        "PoB2 headless load failed:\nstderr:\n{}\nstdout:\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout),
    );

    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    let (shadow_saved, duelist_saved) = stdout
        .split_once("\n===POE2LAB_SPLIT===\n")
        .expect("split saved XMLs");

    // Round-trip `BuildSpec -> XML -> PoB2 load -> SaveDB -> xml_to_buildspec`!
    let shadow_rt = xml_to_buildspec(shadow_saved).expect("parse Shadow SaveDB XML");
    assert_eq!(shadow_rt.character, shadow.character);
    let mut expected_shadow_nodes = shadow.tree.nodes.clone();
    expected_shadow_nodes.sort_unstable();
    assert_eq!(shadow_rt.tree.nodes, expected_shadow_nodes);
    assert_eq!(shadow_rt.tree.weapon_set_1, shadow.tree.weapon_set_1);
    assert_eq!(shadow_rt.tree.variants, shadow.tree.variants);
    assert_eq!(shadow_rt.tree.jewels.get(&38296).map(String::as_str), Some("item-3"));
    assert_eq!(shadow_rt.skills.len(), shadow.skills.len());
    for (orig, rt) in shadow.skills.iter().zip(shadow_rt.skills.iter()) {
        assert_eq!(rt.sets, orig.sets);
        assert_eq!(rt.full_dps, orig.full_dps);
        assert_eq!(rt.gems.len(), orig.gems.len());
        for (og, rg) in orig.gems.iter().zip(rt.gems.iter()) {
            assert_eq!(rg.id, og.id);
            assert_eq!(rg.level, og.level);
            assert_eq!(rg.quality, og.quality);
            assert_eq!(rg.enabled, og.enabled);
            assert_eq!(rg.count, og.count);
        }
    }

    let duelist_rt = xml_to_buildspec(duelist_saved).expect("parse Duelist SaveDB XML");
    assert_eq!(duelist_rt.character, duelist.character);
    let mut expected_duelist_nodes = duelist.tree.nodes.clone();
    expected_duelist_nodes.sort_unstable();
    assert_eq!(duelist_rt.tree.nodes, expected_duelist_nodes);
    assert_eq!(duelist_rt.tree.weapon_set_1, duelist.tree.weapon_set_1);
    assert_eq!(duelist_rt.tree.weapon_set_2, duelist.tree.weapon_set_2);
    assert_eq!(duelist_rt.tree.weapon_set_3, duelist.tree.weapon_set_3);
    assert_eq!(duelist_rt.tree.attributes, duelist.tree.attributes);
    assert_eq!(duelist_rt.runes, duelist.runes);
}
