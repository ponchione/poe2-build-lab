use std::collections::BTreeMap;

use serde::Deserialize;

use super::{ConfigValue, decode_share_code, encode_share_code, xml_to_buildspec};

#[derive(Debug, Deserialize)]
struct TomlWrapper {
    val: ConfigValue,
}

#[test]
fn config_value_visitor_handles_json_and_toml_edge_cases() {
    assert_eq!(
        serde_json::from_str::<ConfigValue>("true").unwrap(),
        ConfigValue::Bool(true)
    );
    assert_eq!(
        serde_json::from_str::<ConfigValue>("-60").unwrap(),
        ConfigValue::Int(-60)
    );
    assert_eq!(
        serde_json::from_str::<ConfigValue>("9223372036854775807").unwrap(),
        ConfigValue::Int(i64::MAX)
    );
    assert_eq!(
        serde_json::from_str::<ConfigValue>("18446744073709551615").unwrap(),
        ConfigValue::Float(u64::MAX as f64)
    );
    assert_eq!(
        serde_json::from_str::<ConfigValue>("3.25").unwrap(),
        ConfigValue::Float(3.25)
    );
    assert_eq!(
        serde_json::from_str::<ConfigValue>("\"Pinnacle\"").unwrap(),
        ConfigValue::String("Pinnacle".to_string())
    );
    assert!(serde_json::from_str::<ConfigValue>("null").is_err());
    assert!(serde_json::from_str::<ConfigValue>("[1]").is_err());
    assert!(serde_json::from_str::<ConfigValue>("{\"k\":1}").is_err());

    assert_eq!(
        toml::from_str::<TomlWrapper>("val = false").unwrap().val,
        ConfigValue::Bool(false)
    );
    assert_eq!(
        toml::from_str::<TomlWrapper>("val = -50").unwrap().val,
        ConfigValue::Int(-50)
    );
    assert_eq!(
        toml::from_str::<TomlWrapper>("val = 2.5").unwrap().val,
        ConfigValue::Float(2.5)
    );
    assert_eq!(
        toml::from_str::<TomlWrapper>("val = \"Boss\"").unwrap().val,
        ConfigValue::String("Boss".to_string())
    );
}

#[test]
fn share_code_fast_and_slow_paths_decode_identically() {
    let xml = "<PathOfBuilding2><Build level=\"92\" className=\"Shadow\"/></PathOfBuilding2>";
    let code = encode_share_code(xml).expect("encode share code");
    assert_eq!(decode_share_code(&code).expect("fast path"), xml);

    let std_b64_with_ws = format!("  {}\n  ", code.replace('-', "+").replace('_', "/"));
    assert_eq!(decode_share_code(&std_b64_with_ws).expect("slow path"), xml);
}

#[test]
fn xml_to_buildspec_skips_ignored_tags_and_preserves_order() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" className="Shadow" ascendClassName="Infiltrator" mainSocketGroup="1">
    <PlayerStat stat="Life" value="2500"/>
    <MinionStat stat="Life" value="1000"/>
    <FullDPSSkill stat="Fireball" value="12345"/>
  </Build>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classId="4" ascendClassId="2" classInternalId="4" ascendancyInternalId="Shadow2" nodes="44683,45406,52980,44343">
      <Overrides>
        <AttributeOverride strNodes="44343" dexNodes="" intNodes=""/>
      </Overrides>
    </Spec>
  </Tree>
  <Items activeItemSet="1" weaponSet="1">
    <Item id="1" variantAlt2="4" variantAlt="2" variant="1">
      Rarity: UNIQUE
      Test Item
    </Item>
    <ItemSet id="1" weaponSet="1">
      <Slot name="Ring 1" itemId="1"/>
    </ItemSet>
  </Items>
  <Config activeConfigSet="1">
    <ConfigSet id="1">
      <Input number="-60" name="resistancePenalty"/>
      <Input string="Pinnacle" name="enemyIsBoss"/>
      <Placeholder name="ignored" number="1"/>
    </ConfigSet>
  </Config>
  <Notes>Ignored notes text</Notes>
</PathOfBuilding2>"#;

    let spec = xml_to_buildspec(xml).expect("parse XML");
    assert_eq!(spec.character.level, 90);
    assert_eq!(spec.items.len(), 1);
    assert_eq!(spec.items[0].variant, Some(1));
    assert_eq!(spec.items[0].variant_alts, vec![2, 4]);
    assert_eq!(
        spec.config,
        BTreeMap::from([
            (
                "enemyIsBoss".to_string(),
                ConfigValue::String("Pinnacle".to_string())
            ),
            ("resistancePenalty".to_string(), ConfigValue::Int(-60)),
        ])
    );
}
