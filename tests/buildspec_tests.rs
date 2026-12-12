use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use poe2lab::buildspec::{
    BuildSpec, BuildSpecError, ConfigValue, CustomModifierBlock, GemSpec, InputFormat, ItemSpec,
    MilestoneContext, QUEST_REWARD_CHECKBOXES, QUEST_REWARD_CHOICES, SkillGroup, XmlRenderOptions,
    buildspec_to_xml, buildspec_to_xml_with_options, decode_share_code, encode_share_code,
    load_buildspec_input, xml_to_buildspec,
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
    let item_set_start = xml.find("<ItemSet ").expect("XML contains <ItemSet");
    let item_set_end = xml[item_set_start..]
        .find("</ItemSet>")
        .map(|rel| item_set_start + rel)
        .expect("XML contains </ItemSet>");
    let item_set_xml = &xml[item_set_start..item_set_end];
    assert!(
        !item_set_xml.contains(r#"itemId="3""#),
        "passive jewel itemId=\"3\" must NOT appear as an ItemSet <Slot>; ItemSet was:\n{item_set_xml}"
    );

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

#[test]
fn c2_skill_id_only_granted_skill_round_trips_without_emitting_gem_id() {
    let wand_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
	<Build level="78" targetVersion="0_1" className="Shadow" ascendClassName="None" mainSocketGroup="1" viewMode="TREE" characterLevelAutoMode="false"/>
	<Tree activeSpec="1">
		<Spec treeVersion="1_0" classId="4" ascendClassId="0" classInternalId="4" ascendancyInternalId="" secondaryAscendClassId="0" nodes="44683" masteryEffects="">
			<Sockets/>
			<Overrides>
				<AttributeOverride strNodes="" dexNodes="" intNodes=""/>
			</Overrides>
		</Spec>
	</Tree>
	<Skills activeSkillSet="1">
		<SkillSet id="1">
			<Skill enabled="true" set1="true" set2="false" set3="false" includeInFullDPS="true" mainActiveSkill="1" mainActiveSkillCalcs="1" slot="Weapon 1" source="Item:5:Gloom Spire, Withered Wand">
				<Gem skillId="WeaponGrantedChaosboltPlayer" level="18" quality="0" enabled="true" enableGlobal1="true" enableGlobal2="true" count="1"/>
				<Gem gemId="Metadata/Items/Gems/SupportGemArcaneTempo" level="1" quality="0" enabled="true" count="1"/>
			</Skill>
		</SkillSet>
	</Skills>
	<Items activeItemSet="1" weaponSet="1">
		<Item id="5">
Rarity: RARE
Gloom Spire
Withered Wand
Implicits: 1
Grants Skill: Level 18 Chaos Bolt
+25% increased Spell Damage
		</Item>
		<ItemSet id="1" title="Default" weaponSet="1">
			<Slot name="Weapon 1" itemId="5"/>
		</ItemSet>
	</Items>
	<Config activeConfigSet="1">
		<ConfigSet id="1" title="Default"/>
	</Config>
</PathOfBuilding2>
"#;

    let parsed = xml_to_buildspec(wand_xml).expect("parse wand XML");
    assert_eq!(parsed.skills.len(), 1);
    let grp = &parsed.skills[0];
    assert!(grp.full_dps);
    assert_eq!(grp.slot.as_deref(), Some("Weapon 1"));
    // Sparse desktop item id 5 remaps to 1-based index 1 matching buildspec_to_xml.
    assert_eq!(grp.source.as_deref(), Some("Item:1:Gloom Spire, Withered Wand"));
    assert_eq!(grp.gems.len(), 2);
    assert!(
        grp.gems[0].id.is_empty(),
        "skillId-only entry must not conflate into GemSpec.id"
    );
    assert_eq!(
        grp.gems[0].skill_id.as_deref(),
        Some("WeaponGrantedChaosboltPlayer")
    );
    assert_eq!(
        grp.gems[1].id,
        "Metadata/Items/Gems/SupportGemArcaneTempo"
    );
    assert_eq!(grp.gems[1].skill_id, None);

    // TOML & JSON round-trip preserves skill_id cleanly without requiring id.
    let toml_s = parsed.to_toml_string().expect("serialize TOML");
    let from_toml = BuildSpec::from_toml_str(&toml_s).expect("parse TOML");
    assert_eq!(from_toml, parsed);

    let json_s = parsed.to_json_string().expect("serialize JSON");
    let from_json = BuildSpec::from_json_str(&json_s).expect("parse JSON");
    assert_eq!(from_json, parsed);

    // Rendering back to XML MUST emit `skillId="..."` WITHOUT `gemId="..."` on the granted skill.
    let ctx = MilestoneContext::for_milestone("early-maps").expect("early-maps");
    let rendered = buildspec_to_xml(&parsed, &ctx).expect("render XML");
    let chaos_gem_line = rendered
        .lines()
        .find(|l| l.contains("WeaponGrantedChaosboltPlayer"))
        .expect("Chaos Bolt <Gem> line present");
    assert!(
        chaos_gem_line.contains(r#"skillId="WeaponGrantedChaosboltPlayer""#),
        "expected skillId attr, got: {chaos_gem_line}"
    );
    assert!(
        !chaos_gem_line.contains("gemId="),
        "skillId-only gem MUST NOT emit gemId attr, got: {chaos_gem_line}"
    );
    assert!(rendered.contains(r#"gemId="Metadata/Items/Gems/SupportGemArcaneTempo""#));

    // Re-parsing rendered XML is structural identity.
    let reparsed = xml_to_buildspec(&rendered).expect("reparse rendered XML");
    assert_eq!(reparsed.skills, parsed.skills);

    // Validation still rejects a gem with NEITHER id NOR skill_id.
    let mut bad = parsed.clone();
    bad.skills[0].gems[0].skill_id = None;
    assert!(matches!(
        buildspec_to_xml(&bad, &ctx),
        Err(BuildSpecError::EmptyGemId)
    ));
}

#[test]
fn h5_round_trips_custom_modifier_blocks_stat_set_corrupted_enable_global_and_minions() {
    let rich_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
	<Build level="90" targetVersion="0_1" className="Witch" ascendClassName="Infernalist" mainSocketGroup="1" viewMode="TREE" characterLevelAutoMode="false">
		<Spectre id="Metadata/Monsters/LeagueAbyss/Lightless/Cocoon3Spectre"/>
		<BeastCompanion id="Metadata/Monsters/EtchedBeetles/SmallEtchedBeetleArmoured"/>
	</Build>
	<Tree activeSpec="1">
		<Spec treeVersion="1_0" classId="1" ascendClassId="1" classInternalId="1" ascendancyInternalId="Witch1" secondaryAscendClassId="0" nodes="54447,32699" masteryEffects="">
			<Sockets/>
			<Overrides>
				<AttributeOverride strNodes="" dexNodes="" intNodes=""/>
			</Overrides>
		</Spec>
	</Tree>
	<Skills activeSkillSet="1">
		<SkillSet id="1">
			<Skill enabled="true" set1="true" set2="true" set3="true" includeInFullDPS="true" mainActiveSkill="1" mainActiveSkillCalcs="1" label="Corrupted Fireball">
				<Gem gemId="Metadata/Items/Gem/SkillGemFireball" level="20" quality="20" enabled="true" enableGlobal1="false" enableGlobal2="true" count="1" corrupted="true" corruptLevel="1" skillPart="1" skillPartCalcs="2" skillStageCount="3" skillStageCountCalcs="4" skillMineCount="2" skillMineCountCalcs="5">
					<StatSetIndex grantedEffect="FireballPlayer" index="2"/>
					<StatSetCalcsIndex grantedEffect="FireballPlayer" index="2"/>
				</Gem>
			</Skill>
			<Skill enabled="true" set1="true" set2="true" set3="true" includeInFullDPS="false" mainActiveSkill="1" mainActiveSkillCalcs="1" label="Spectre Group">
				<Gem gemId="Metadata/Items/Gems/SkillGemSkeletalSniper" nameSpec="Spectre: Lightless Abomination" level="19" quality="0" enabled="true" count="2" corrupted="true" corruptLevel="-1" skillMinion="Metadata/Monsters/LeagueAbyss/Lightless/Cocoon3Spectre" skillMinionCalcs="Metadata/Monsters/LeagueAbyss/Lightless/Cocoon3Spectre" skillMinionItemSet="1" skillMinionItemSetCalcs="1" skillMinionSkill="2" skillMinionSkillCalcs="3">
					<MinionSkillIndexLookup grantedEffect="SummonSkeletalSnipersPlayer">
						<MinionSkillIndexMap skillIndex="1" statSetIndex="2"/>
						<MinionSkillIndexMap skillIndex="2" statSetIndex="1"/>
					</MinionSkillIndexLookup>
					<MinionSkillIndexLookupCalcs grantedEffect="SummonSkeletalSnipersPlayer">
						<MinionSkillIndexMap skillIndex="1" statSetIndex="2"/>
					</MinionSkillIndexLookupCalcs>
				</Gem>
			</Skill>
		</SkillSet>
	</Skills>
	<Items activeItemSet="1" weaponSet="1">
		<ItemSet id="1" title="Default" weaponSet="1"/>
	</Items>
	<Config activeConfigSet="1">
		<ConfigSet id="1" title="Default">
			<Input name="resistancePenalty" number="-60"/>
			<Input name="enemyIsBoss" string="Pinnacle"/>
			<CustomModifierBlock enabled="true" title="Default">
				
			</CustomModifierBlock>
			<CustomModifierBlock enabled="true" title="Custom Life">
				+500 to maximum Life
				+20% increased Spell Damage
			</CustomModifierBlock>
			<CustomModifierBlock enabled="false" title="Disabled Test">
				+9999 to maximum Life
			</CustomModifierBlock>
		</ConfigSet>
	</Config>
</PathOfBuilding2>
"#;

    let parsed = xml_to_buildspec(rich_xml).expect("parse rich XML");

    // <Spectre> & <BeastCompanion>
    assert_eq!(
        parsed.spectres,
        vec!["Metadata/Monsters/LeagueAbyss/Lightless/Cocoon3Spectre"]
    );
    assert_eq!(
        parsed.beast_companions,
        vec!["Metadata/Monsters/EtchedBeetles/SmallEtchedBeetleArmoured"]
    );

    // <CustomModifierBlock> (empty default skipped, enabled + disabled non-empty preserved)
    assert_eq!(parsed.custom_modifier_blocks.len(), 2);
    assert_eq!(parsed.custom_modifier_blocks[0].title, "Custom Life");
    assert!(parsed.custom_modifier_blocks[0].enabled);
    assert!(parsed.custom_modifier_blocks[0].text.contains("+500 to maximum Life"));
    assert_eq!(parsed.custom_modifier_blocks[1].title, "Disabled Test");
    assert!(!parsed.custom_modifier_blocks[1].enabled);
    assert_eq!(parsed.custom_modifier_blocks[1].text, "+9999 to maximum Life");

    // Gem 0: corrupted, corruptLevel, enableGlobal1/2, StatSetIndex, StatSetCalcsIndex, mine/calcs
    let fb = &parsed.skills[0].gems[0];
    assert!(fb.corrupted);
    assert_eq!(fb.corrupt_level, 1);
    assert!(!fb.enable_global1);
    assert!(fb.enable_global2);
    assert_eq!(fb.skill_part, Some(1));
    assert_eq!(fb.skill_part_calcs, Some(2));
    assert_eq!(fb.skill_stage_count, Some(3));
    assert_eq!(fb.skill_stage_count_calcs, Some(4));
    assert_eq!(fb.skill_mine_count, Some(2));
    assert_eq!(fb.skill_mine_count_calcs, Some(5));
    assert_eq!(fb.stat_set.get("FireballPlayer"), Some(&2));
    assert_eq!(fb.stat_set_calcs.get("FireballPlayer"), Some(&2));

    // Gem 1: Spectre nameSpec, corruptLevel=-1, skillMinion*, MinionSkillIndexLookup*
    let sp = &parsed.skills[1].gems[0];
    assert_eq!(sp.name_spec.as_deref(), Some("Spectre: Lightless Abomination"));
    assert!(sp.corrupted);
    assert_eq!(sp.corrupt_level, -1);
    assert_eq!(
        sp.skill_minion.as_deref(),
        Some("Metadata/Monsters/LeagueAbyss/Lightless/Cocoon3Spectre")
    );
    assert_eq!(sp.skill_minion_item_set, Some(1));
    assert_eq!(sp.skill_minion_skill, Some(2));
    assert_eq!(sp.skill_minion_skill_calcs, Some(3));
    assert_eq!(
        sp.minion_skill_stat_set_lookup
            .get("SummonSkeletalSnipersPlayer")
            .and_then(|m| m.get(&1)),
        Some(&2)
    );
    assert_eq!(
        sp.minion_skill_stat_set_lookup_calcs
            .get("SummonSkeletalSnipersPlayer")
            .and_then(|m| m.get(&1)),
        Some(&2)
    );

    // TOML + JSON round-trip (including nested u32 maps!).
    let toml_s = parsed.to_toml_string().expect("serialize rich TOML");
    let from_toml = BuildSpec::from_toml_str(&toml_s).expect("parse rich TOML");
    assert_eq!(from_toml, parsed);

    let json_s = parsed.to_json_string().expect("serialize rich JSON");
    let from_json = BuildSpec::from_json_str(&json_s).expect("parse rich JSON");
    assert_eq!(from_json, parsed);

    // XML -> BuildSpec -> XML -> BuildSpec identity.
    let ctx = MilestoneContext::endgame();
    let rendered = buildspec_to_xml(&parsed, &ctx).expect("render rich XML");
    assert!(rendered.contains(r#"<Spectre id="Metadata/Monsters/LeagueAbyss/Lightless/Cocoon3Spectre"/>"#));
    assert!(rendered.contains(r#"<BeastCompanion id="Metadata/Monsters/EtchedBeetles/SmallEtchedBeetleArmoured"/>"#));
    assert!(rendered.contains(r#"corrupted="true""#));
    assert!(rendered.contains(r#"corruptLevel="1""#));
    assert!(rendered.contains(r#"enableGlobal1="false""#));
    assert!(rendered.contains(r#"enableGlobal2="true""#));
    assert!(rendered.contains(r#"<StatSetIndex grantedEffect="FireballPlayer" index="2"/>"#));
    assert!(rendered.contains(r#"<MinionSkillIndexLookup grantedEffect="SummonSkeletalSnipersPlayer">"#));
    assert!(rendered.contains(r#"<CustomModifierBlock enabled="true" title="Custom Life">"#));
    assert!(rendered.contains(r#"<CustomModifierBlock enabled="false" title="Disabled Test">"#));

    let reparsed = xml_to_buildspec(&rendered).expect("reparse rich XML");
    let rendered_2 = buildspec_to_xml(&reparsed, &ctx).expect("re-render rich XML");
    let reparsed_2 = xml_to_buildspec(&rendered_2).expect("re-parse rich XML");
    assert_eq!(reparsed, reparsed_2);
    assert_eq!(reparsed.spectres, parsed.spectres);
    assert_eq!(reparsed.beast_companions, parsed.beast_companions);
    assert_eq!(reparsed.custom_modifier_blocks, parsed.custom_modifier_blocks);
    assert_eq!(reparsed.skills, parsed.skills);
}

#[test]
fn h6_all_choice_quests_match_upstream_quest_rewards_lua_and_reset_by_act() {
    // 1. Verify QUEST_REWARD_CHOICES (8 entries) and QUEST_REWARD_CHECKBOXES (9 entries)
    //    directly against `vendor/PathOfBuilding-PoE2/src/Data/QuestRewards.lua` when present.
    assert_eq!(QUEST_REWARD_CHECKBOXES.len(), 9);
    assert_eq!(QUEST_REWARD_CHOICES.len(), 8);

    let paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
        .expect("workspace paths");
    let quest_lua_path = paths.pob2_src_dir().join("Data").join("QuestRewards.lua");
    if quest_lua_path.is_file() && paths.luajit_bin().is_file() {
        let lua_check = r#"
local qr = dofile("Data/QuestRewards.lua")
for _, q in ipairs(qr) do
    if q.useConfig ~= false then
        local key = "quest" .. q.Description .. q.Area .. q.Info
        local kind = q.Options and "choice" or "checkbox"
        io.stdout:write(string.format("%s|%d|%s\n", kind, q.Act, key))
    end
end
"#;
        let output = Command::new(paths.luajit_bin())
            .arg("-e")
            .arg(lua_check)
            .current_dir(paths.pob2_src_dir())
            .output()
            .expect("run luajit against QuestRewards.lua");
        assert!(
            output.status.success(),
            "QuestRewards.lua probe failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
        let mut lua_checkboxes = Vec::new();
        let mut lua_choices = Vec::new();
        for line in stdout.lines() {
            let parts: Vec<&str> = line.splitn(3, '|').collect();
            assert_eq!(parts.len(), 3, "unexpected line: {line}");
            let act: u8 = parts[1].parse().expect("parse act");
            let key = parts[2].to_string();
            if parts[0] == "choice" {
                lua_choices.push((act, key));
            } else {
                lua_checkboxes.push((act, key));
            }
        }
        let rust_checkboxes: Vec<(u8, String)> = QUEST_REWARD_CHECKBOXES
            .iter()
            .map(|&(a, k)| (a, k.to_string()))
            .collect();
        let rust_choices: Vec<(u8, String)> = QUEST_REWARD_CHOICES
            .iter()
            .map(|&(a, k)| (a, k.to_string()))
            .collect();
        assert_eq!(
            rust_checkboxes, lua_checkboxes,
            "QUEST_REWARD_CHECKBOXES drifted from Data/QuestRewards.lua"
        );
        assert_eq!(
            rust_choices, lua_choices,
            "QUEST_REWARD_CHOICES drifted from Data/QuestRewards.lua"
        );
    }

    // 2. Put all 8 choice quests into spec.config and verify act-gating across act1, act3, act6.
    let mut spec = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse Shadow");
    for &(_, key) in QUEST_REWARD_CHOICES {
        spec.config.insert(
            key.to_string(),
            ConfigValue::String("+5% to all Elemental Resistances".to_string()),
        );
    }

    // Act 1 resets all 8 Act 2-5 choice quests to "None".
    let act1 = MilestoneContext::for_milestone("act1").expect("act1");
    let act1_xml = buildspec_to_xml(&spec, &act1).expect("render act1");
    let act1_parsed = xml_to_buildspec(&act1_xml).expect("parse act1");
    for &(_, key) in QUEST_REWARD_CHOICES {
        assert_eq!(
            act1_parsed.config.get(key),
            Some(&ConfigValue::String("None".to_string())),
            "Act 1 must reset choice quest `{key}` to None"
        );
    }

    // Act 3 keeps Act 2 & Act 3 choice quests, resets all 6 Act 4 & Act 5 choice quests to "None".
    let act3 = MilestoneContext::for_milestone("act3").expect("act3");
    let act3_xml = buildspec_to_xml(&spec, &act3).expect("render act3");
    let act3_parsed = xml_to_buildspec(&act3_xml).expect("parse act3");
    for &(quest_act, key) in QUEST_REWARD_CHOICES {
        if quest_act <= 3 {
            assert_eq!(
                act3_parsed.config.get(key),
                Some(&ConfigValue::String(
                    "+5% to all Elemental Resistances".to_string()
                )),
                "Act 3 must preserve Act {quest_act} choice quest `{key}`"
            );
        } else {
            assert_eq!(
                act3_parsed.config.get(key),
                Some(&ConfigValue::String("None".to_string())),
                "Act 3 must reset Act {quest_act} choice quest `{key}` to None"
            );
        }
    }

    // Act 6 preserves all 8 choice quests.
    let act6 = MilestoneContext::for_milestone("act6").expect("act6");
    let act6_xml = buildspec_to_xml(&spec, &act6).expect("render act6");
    let act6_parsed = xml_to_buildspec(&act6_xml).expect("parse act6");
    for &(_, key) in QUEST_REWARD_CHOICES {
        assert_eq!(
            act6_parsed.config.get(key),
            Some(&ConfigValue::String(
                "+5% to all Elemental Resistances".to_string()
            )),
            "Act 6 must preserve choice quest `{key}`"
        );
    }
}

#[test]
fn m2_and_m15_override_merges_maps_prefers_stem_and_preserves_allocation_order() {
    let dir = tempdir().expect("tempdir");
    let base_path = dir.path().join("my_shadow.toml");
    let stem_override = dir.path().join("my_shadow.act3.toml");
    let fallback_override = dir.path().join("spec.act3.toml");

    let mut base = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse Shadow");
    base.tree.allocation_order = vec![52980, 44343, 55276, 18970];
    base.tree.variants.insert(10001, 20001);
    base.tree
        .jewels
        .insert(26725, "jewel-sapphire-1".to_string());
    base.runes
        .insert("Helmet Rune #1".to_string(), "Desert Rune".to_string());
    base.runes
        .insert("Body Armour Rune #1".to_string(), "Iron Rune".to_string());
    base.config.insert(
        "conditionEnemyShocked".to_string(),
        ConfigValue::Bool(true),
    );
    fs::write(&base_path, base.to_toml_string().expect("serialize base")).expect("write base");

    // Stale spec.act3.toml should lose to <stem>.act3.toml.
    fs::write(
        &fallback_override,
        r#"
[character]
level = 99
"#,
    )
    .expect("write fallback override");

    fs::write(
        &stem_override,
        r#"
[character]
level = 40

[tree]
variants = { 42151 = 99999 }
jewels = { 38296 = "jewel-override" }

[runes]
"Helmet Rune #1" = "Storm Rune"

[config]
"questAct 3Venom CryptsVenom Draught" = "25% increased Mana Regeneration Rate"
"#,
    )
    .expect("write stem override");

    let merged =
        BuildSpec::load_with_milestone(&base_path, Some("act3")).expect("load with stem override");

    // Picked my_shadow.act3.toml (level 40), NOT spec.act3.toml (level 99).
    assert_eq!(merged.character.level, 40);
    assert_eq!(merged.meta.milestone, "act3");

    // Preserved allocation_order when omitted from override.
    assert_eq!(merged.tree.allocation_order, vec![52980, 44343, 55276, 18970]);

    // Non-empty maps MERGED keys instead of clobbering unmentioned keys from base.
    assert_eq!(merged.tree.variants.get(&10001), Some(&20001));
    assert_eq!(merged.tree.variants.get(&42151), Some(&99999));
    assert_eq!(
        merged.tree.jewels.get(&26725).map(String::as_str),
        Some("jewel-sapphire-1")
    );
    assert_eq!(
        merged.tree.jewels.get(&38296).map(String::as_str),
        Some("jewel-override")
    );
    assert_eq!(
        merged.runes.get("Body Armour Rune #1").map(String::as_str),
        Some("Iron Rune")
    );
    assert_eq!(
        merged.runes.get("Helmet Rune #1").map(String::as_str),
        Some("Storm Rune")
    );
    assert_eq!(
        merged.config.get("conditionEnemyShocked"),
        Some(&ConfigValue::Bool(true))
    );
    assert!(merged
        .config
        .contains_key("questAct 2Valley of the TitansMedallion"));
    assert_eq!(
        merged.config.get("questAct 3Venom CryptsVenom Draught"),
        Some(&ConfigValue::String(
            "25% increased Mana Regeneration Rate".to_string()
        ))
    );

    // Explicit allocation_order in override replaces base allocation_order; empty skips serializing.
    let explicit_order = dir.path().join("my_shadow.act1.toml");
    fs::write(
        &explicit_order,
        r#"
[tree]
allocation_order = [52980, 44343]
"#,
    )
    .expect("write act1 override");
    let merged_act1 =
        BuildSpec::load_with_milestone(&base_path, Some("act1")).expect("load act1 override");
    assert_eq!(merged_act1.tree.allocation_order, vec![52980, 44343]);

    let empty_order_toml = BuildSpec::from_toml_str(SHADOW_TOML)
        .expect("parse Shadow")
        .to_toml_string()
        .expect("serialize");
    assert!(
        !empty_order_toml.contains("allocation_order"),
        "empty allocation_order must skip serializing"
    );
}

#[test]
fn m4_validation_rejects_duplicate_item_slot_and_non_finite_config_floats() {
    let ctx = MilestoneContext::endgame();

    // Duplicate item slot with distinct keys.
    let mut dup_slot = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse Shadow");
    dup_slot.items.push(ItemSpec {
        key: "ring-1-duplicate".to_string(),
        slot: Some("Ring 1".to_string()),
        raw: "Rarity: RARE\nSecond Ring\nIron Ring\nImplicits: 0\n+20 to maximum Life".to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
    });
    assert!(matches!(
        buildspec_to_xml(&dup_slot, &ctx),
        Err(BuildSpecError::DuplicateItemSlot { ref slot, .. }) if slot == "Ring 1"
    ));

    // Non-finite float in spec.config (NaN, +Inf, -Inf).
    for bad_float in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut bad = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse Shadow");
        bad.config
            .insert("multiplierTestFloat".to_string(), ConfigValue::Float(bad_float));
        assert!(matches!(
            buildspec_to_xml(&bad, &ctx),
            Err(BuildSpecError::NonFiniteConfigFloat { ref name, .. }) if name == "multiplierTestFloat"
        ));
    }

    // Non-finite float in uptime_claims.
    let mut bad_claim = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse Shadow");
    bad_claim.uptime_claims[0].value = ConfigValue::Float(f64::NAN);
    assert!(matches!(
        buildspec_to_xml(&bad_claim, &ctx),
        Err(BuildSpecError::NonFiniteConfigFloat { .. })
    ));

    // Non-finite number in XML <Input> rejected on parse.
    let nan_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
	<Build level="50" className="Shadow"/>
	<Config activeConfigSet="1">
		<ConfigSet id="1" title="Default">
			<Input name="badVal" number="NaN"/>
		</ConfigSet>
	</Config>
</PathOfBuilding2>"#;
    assert!(matches!(
        xml_to_buildspec(nan_xml),
        Err(BuildSpecError::InvalidXml(_))
    ));
}

#[test]
fn h6_m10_l3_canonical_load_buildspec_input_honors_workspace_milestones_and_strips_xml_keys() {
    let dir = tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join("profiles")).expect("mkdir profiles");
    fs::write(
        dir.path().join("profiles/milestones.toml"),
        r#"
schema_version = 1
default_milestone = "endgame"

[milestones.act1]
name = "act1"
level = 19
act = 1
quest_weapon_set_points = 4
resistance_penalty = -10
enemy_is_boss = "Boss"
ascendancy_points = 0

[milestones.endgame]
name = "endgame"
level = 95
act = 6
quest_weapon_set_points = 24
resistance_penalty = -50
enemy_is_boss = "Pinnacle"
ascendancy_points = 8
"#,
    )
    .expect("write custom milestones.toml");

    let custom_ws = WorkspacePaths {
        root: dir.path().to_path_buf(),
    };

    // Build an XML that has early-maps enemyIsBoss="Boss", Act 4 Tawhoa's Test, Act 5 Seven Pillars,
    // plus a lawful non-milestone config key (`conditionEnemyShocked`).
    let mut spec = BuildSpec::from_toml_str(SHADOW_TOML).expect("parse Shadow");
    spec.config.insert(
        "questAct 4Halls Of The DeadTawhoa's Test".to_string(),
        ConfigValue::String("+5% to Lightning Resistance".to_string()),
    );
    spec.config.insert(
        "questInterlude 2QimahSeven Pillars".to_string(),
        ConfigValue::String("+5% to all Elemental Resistances".to_string()),
    );
    let early_ctx = MilestoneContext::for_milestone("early-maps").expect("early-maps");
    let raw_xml = buildspec_to_xml(&spec, &early_ctx).expect("render early-maps XML");
    let share_code = encode_share_code(&raw_xml).expect("encode share code");
    let xml_path = dir.path().join("build.xml");
    fs::write(&xml_path, &raw_xml).expect("write xml");

    // 1. Overriding XML with `--milestone endgame` loads custom milestones.toml (level 95, -50 res)
    //    and strips `enemyIsBoss` ("Boss") + `resistancePenalty` + quest checkboxes while preserving
    //    lawful Act 4/5 choices and non-milestone config keys.
    let loaded_endgame = load_buildspec_input(
        &xml_path.display().to_string(),
        Some("endgame"),
        Some(&custom_ws),
    )
    .expect("load xml as endgame");
    assert_eq!(loaded_endgame.format, InputFormat::Pob2Xml);
    assert_eq!(loaded_endgame.milestone, "endgame");
    assert_eq!(loaded_endgame.milestone_context.level, 95);
    assert_eq!(loaded_endgame.milestone_context.resistance_penalty, -50);
    assert_eq!(loaded_endgame.milestone_context.enemy_is_boss, "Pinnacle");
    assert!(!loaded_endgame.spec.config.contains_key("enemyIsBoss"));
    assert!(!loaded_endgame.spec.config.contains_key("resistancePenalty"));
    assert!(
        loaded_endgame
            .spec
            .config
            .contains_key("questAct 4Halls Of The DeadTawhoa's Test")
    );
    assert!(
        loaded_endgame
            .spec
            .config
            .contains_key("questInterlude 2QimahSeven Pillars")
    );
    assert_eq!(
        loaded_endgame.spec.config.get("conditionEnemyShocked"),
        Some(&ConfigValue::Bool(true))
    );

    // 2. Overriding share code with `--milestone act1` loads custom milestones.toml (level 19, -10 res)
    //    and strips all Act 2-5 choice quests as well as milestone baseline keys.
    let loaded_act1 =
        load_buildspec_input(&share_code, Some("act1"), Some(&custom_ws)).expect("load code act1");
    assert_eq!(loaded_act1.format, InputFormat::ShareCode);
    assert_eq!(loaded_act1.milestone, "act1");
    assert_eq!(loaded_act1.milestone_context.level, 19);
    assert_eq!(loaded_act1.milestone_context.resistance_penalty, -10);
    for &(_, choice_key) in QUEST_REWARD_CHOICES {
        assert!(
            !loaded_act1.spec.config.contains_key(choice_key),
            "Act 1 milestone override must strip future choice quest `{choice_key}`"
        );
    }
    assert_eq!(
        loaded_act1.spec.config.get("conditionEnemyShocked"),
        Some(&ConfigValue::Bool(true))
    );

    // 3. Loading XML WITHOUT milestone override preserves raw_xml and does NOT strip spec.config.
    let loaded_raw = load_buildspec_input(
        &xml_path.display().to_string(),
        None,
        Some(&custom_ws),
    )
    .expect("load raw xml");
    assert!(loaded_raw.raw_xml.is_some());
    assert_eq!(
        loaded_raw.spec.config.get("enemyIsBoss"),
        Some(&ConfigValue::String("Boss".to_string()))
    );

    // Verify SkillGroup / GemSpec Default + CustomModifierBlock Default work ergonomically.
    let default_group = SkillGroup::default();
    assert!(default_group.enabled);
    assert_eq!(default_group.sets, vec![1, 2, 3]);
    let default_gem = GemSpec::default();
    assert_eq!(default_gem.level, 1);
    assert!(default_gem.enable_global1);
    assert!(!default_gem.enable_global2);
    let default_blk = CustomModifierBlock::default();
    assert_eq!(default_blk.title, "Default");
    assert!(default_blk.enabled);
}
