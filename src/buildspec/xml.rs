use std::collections::{BTreeMap, HashMap};
use std::io::Cursor;

use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer};

use super::BuildSpecError;
use super::schema::{
    AttributeOverrides, BuildSpec, CharacterSpec, ConfigValue, CustomModifierBlock, GemSpec,
    ItemSpec, MetaSpec, MilestoneContext, ObjectiveSpec, SkillGroup, StarterGearSpec, TreeSpec,
    lookup_ascendancy, lookup_ascendancy_by_legacy_id, lookup_ascendancy_by_name, lookup_class,
    lookup_class_by_id,
};
use super::xml_attrs::{
    ParsedConfigSetXml, ParsedItemSetXml, ParsedItemXml, ParsedSkillSetXml, ParsedSlotXml,
    ParsedSpecXml, apply_attribute_override_attrs, apply_build_attrs, apply_config_input_attrs,
    apply_rune_slot_attrs, apply_socket_attrs, apply_variant_override_attrs, apply_weapon_set_tag,
    attr_non_empty_string, attr_u32, attr_usize, parse_custom_mod_attrs, parse_item_attrs,
    parse_item_set_attrs, parse_items_header_attrs, parse_slot_attrs, parse_spec_attrs,
};
use super::xml_fmt::{
    IntBuf, bool_str, check_disjoint_attributes, check_disjoint_sets, format_mastery_effects,
    format_number_for_pob, join_u32_slice, normalize_custom_mod_text_into, normalize_item_raw_into,
    sorted_dedup_owned_u32, sorted_dedup_u32,
};
use super::xml_skills::{
    apply_minion_skill_map_attrs, apply_stat_set_attrs, parse_gem_attrs, parse_skill_attrs,
};

const TARGET_VERSION: &str = "0_1";
const TREE_VERSION: &str = "1_0";

/// Optional controls for XML rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XmlRenderOptions {
    /// Whether to write `spec.uptime_claims` into `<Config><ConfigSet><Input>`.
    /// Defaults to `true`.
    pub apply_uptime_claims: bool,
}

impl Default for XmlRenderOptions {
    fn default() -> Self {
        Self {
            apply_uptime_claims: true,
        }
    }
}

/// Render a `BuildSpec` plus `MilestoneContext` into a PoB2 `<PathOfBuilding2>` save XML document.
///
/// Always writes explicit `resistancePenalty`, quest reward flags, and `enemyIsBoss` from
/// `milestone` rather than relying on PoB2 endgame defaults (§6.5).
pub fn buildspec_to_xml(
    spec: &BuildSpec,
    milestone: &MilestoneContext,
) -> Result<String, BuildSpecError> {
    buildspec_to_xml_with_options(spec, milestone, XmlRenderOptions::default())
}

/// Render a `BuildSpec` plus `MilestoneContext` into PoB2 XML with explicit render options.
pub fn buildspec_to_xml_with_options(
    spec: &BuildSpec,
    milestone: &MilestoneContext,
    options: XmlRenderOptions,
) -> Result<String, BuildSpecError> {
    if spec.character.level == 0 || spec.character.level > 100 {
        return Err(BuildSpecError::InvalidLevel {
            level: spec.character.level,
        });
    }
    if !(1..=3).contains(&spec.character.weapon_set) {
        return Err(BuildSpecError::InvalidWeaponSet {
            set: spec.character.weapon_set,
        });
    }

    let class_info =
        lookup_class(&spec.character.class).ok_or_else(|| BuildSpecError::UnknownClass {
            class: spec.character.class.clone(),
        })?;

    let ascend_info = if spec.character.ascendancy.is_empty() {
        None
    } else {
        let info = lookup_ascendancy(&spec.character.ascendancy).ok_or_else(|| {
            BuildSpecError::UnknownAscendancy {
                ascendancy: spec.character.ascendancy.clone(),
            }
        })?;
        if info.class_name != class_info.name {
            return Err(BuildSpecError::AscendancyClassMismatch {
                class: class_info.name.to_string(),
                ascendancy: spec.character.ascendancy.clone(),
                expected_class: info.class_name.to_string(),
            });
        }
        Some(info)
    };

    let ws0 = sorted_dedup_u32(&spec.tree.nodes);
    let ws1 = sorted_dedup_u32(&spec.tree.weapon_set_1);
    let ws2 = sorted_dedup_u32(&spec.tree.weapon_set_2);
    let ws3 = sorted_dedup_u32(&spec.tree.weapon_set_3);
    check_disjoint_sets(&[(&ws0, 0), (&ws1, 1), (&ws2, 2), (&ws3, 3)])?;

    let mut all_nodes = Vec::with_capacity(2 + ws0.len() + ws1.len() + ws2.len() + ws3.len());
    all_nodes.push(class_info.start_node_id);
    if let Some(asc) = ascend_info {
        all_nodes.push(asc.start_node_id);
    }
    all_nodes.extend_from_slice(&ws0);
    all_nodes.extend_from_slice(&ws1);
    all_nodes.extend_from_slice(&ws2);
    all_nodes.extend_from_slice(&ws3);
    all_nodes.sort_unstable();
    all_nodes.dedup();

    let str_nodes = sorted_dedup_u32(&spec.tree.attributes.str);
    let dex_nodes = sorted_dedup_u32(&spec.tree.attributes.dex);
    let int_nodes = sorted_dedup_u32(&spec.tree.attributes.int);
    check_disjoint_attributes(&str_nodes, &dex_nodes, &int_nodes)?;

    let mut item_key_to_id: HashMap<&str, u32> = HashMap::with_capacity(spec.items.len());
    let mut slot_to_key: HashMap<&str, &str> = HashMap::with_capacity(spec.items.len());
    for (idx, item) in spec.items.iter().enumerate() {
        let id = (idx + 1) as u32;
        if item_key_to_id.insert(item.key.as_str(), id).is_some() {
            return Err(BuildSpecError::DuplicateItemKey {
                key: item.key.clone(),
            });
        }
        if let Some(slot_name) = item
            .slot
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && let Some(first_key) = slot_to_key.insert(slot_name, item.key.as_str())
        {
            return Err(BuildSpecError::DuplicateItemSlot {
                slot: slot_name.to_string(),
                first_key: first_key.to_string(),
                second_key: item.key.clone(),
            });
        }
    }

    let mut resolved_jewels: Vec<(u32, u32)> = Vec::with_capacity(spec.tree.jewels.len());
    for (&node_id, item_key) in &spec.tree.jewels {
        let &item_id = item_key_to_id.get(item_key.as_str()).ok_or_else(|| {
            BuildSpecError::UnknownJewelItemKey {
                node_id,
                item_key: item_key.clone(),
            }
        })?;
        resolved_jewels.push((node_id, item_id));
    }

    for group in &spec.skills {
        for &set in &group.sets {
            if !(1..=3).contains(&set) {
                return Err(BuildSpecError::InvalidWeaponSet { set });
            }
        }
        for gem in &group.gems {
            let has_gem_id = !gem.id.trim().is_empty();
            let has_skill_id = gem
                .skill_id
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
            if !has_gem_id && !has_skill_id {
                return Err(BuildSpecError::EmptyGemId);
            }
        }
    }

    let merged_config = build_effective_config(spec, milestone, options.apply_uptime_claims)?;
    let mut writer = Writer::new_with_indent(Cursor::new(Vec::with_capacity(16 * 1024)), b'\t', 1);
    let mut ib = IntBuf::new();
    let mut text_buf = String::with_capacity(512);

    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))
        .map_err(xml_write_err)?;
    writer
        .write_event(Event::Start(BytesStart::new("PathOfBuilding2")))
        .map_err(xml_write_err)?;

    {
        let ascend_name = ascend_info.map_or("None", |a| a.display_name);
        let mut build_el = BytesStart::new("Build");
        build_el.push_attribute(("level", ib.fmt_u8(spec.character.level)));
        build_el.push_attribute(("targetVersion", TARGET_VERSION));
        build_el.push_attribute(("className", class_info.name));
        build_el.push_attribute(("ascendClassName", ascend_name));
        build_el.push_attribute((
            "mainSocketGroup",
            ib.fmt_u32(spec.character.main_socket_group.max(1)),
        ));
        build_el.push_attribute(("viewMode", "TREE"));
        build_el.push_attribute(("characterLevelAutoMode", "false"));

        let has_children = spec.spectres.iter().any(|s| !s.is_empty())
            || spec.beast_companions.iter().any(|s| !s.is_empty());
        if !has_children {
            writer
                .write_event(Event::Empty(build_el))
                .map_err(xml_write_err)?;
        } else {
            writer
                .write_event(Event::Start(build_el))
                .map_err(xml_write_err)?;
            for id in spec
                .spectres
                .iter()
                .map(String::as_str)
                .filter(|s| !s.is_empty())
            {
                let mut el = BytesStart::new("Spectre");
                el.push_attribute(("id", id));
                writer
                    .write_event(Event::Empty(el))
                    .map_err(xml_write_err)?;
            }
            for id in spec
                .beast_companions
                .iter()
                .map(String::as_str)
                .filter(|s| !s.is_empty())
            {
                let mut el = BytesStart::new("BeastCompanion");
                el.push_attribute(("id", id));
                writer
                    .write_event(Event::Empty(el))
                    .map_err(xml_write_err)?;
            }
            writer
                .write_event(Event::End(BytesEnd::new("Build")))
                .map_err(xml_write_err)?;
        }
    }

    {
        let mut tree_el = BytesStart::new("Tree");
        tree_el.push_attribute(("activeSpec", "1"));
        writer
            .write_event(Event::Start(tree_el))
            .map_err(xml_write_err)?;

        let ascend_internal = ascend_info.map_or("", |a| a.internal_id);
        let nodes_csv = join_u32_slice(&all_nodes);
        let mastery_csv = format_mastery_effects(&spec.tree.mastery_effects);

        let mut spec_el = BytesStart::new("Spec");
        spec_el.push_attribute(("treeVersion", TREE_VERSION));
        spec_el.push_attribute(("classId", ib.fmt_u32(class_info.integer_id)));
        spec_el.push_attribute((
            "ascendClassId",
            ib.fmt_u32(ascend_info.map_or(0, |a| a.ascend_class_id)),
        ));
        spec_el.push_attribute(("classInternalId", ib.fmt_u32(class_info.integer_id)));
        spec_el.push_attribute(("ascendancyInternalId", ascend_internal));
        spec_el.push_attribute(("secondaryAscendClassId", "0"));
        spec_el.push_attribute(("nodes", nodes_csv.as_str()));
        spec_el.push_attribute(("masteryEffects", mastery_csv.as_str()));
        writer
            .write_event(Event::Start(spec_el))
            .map_err(xml_write_err)?;

        for (tag, set_nodes) in [
            ("WeaponSet1", ws1.as_slice()),
            ("WeaponSet2", ws2.as_slice()),
            ("WeaponSet3", ws3.as_slice()),
        ] {
            if !set_nodes.is_empty() {
                let csv = join_u32_slice(set_nodes);
                let mut ws_el = BytesStart::new(tag);
                ws_el.push_attribute(("nodes", csv.as_str()));
                writer
                    .write_event(Event::Empty(ws_el))
                    .map_err(xml_write_err)?;
            }
        }

        if resolved_jewels.is_empty() {
            writer
                .write_event(Event::Empty(BytesStart::new("Sockets")))
                .map_err(xml_write_err)?;
        } else {
            writer
                .write_event(Event::Start(BytesStart::new("Sockets")))
                .map_err(xml_write_err)?;
            for &(node_id, item_id) in &resolved_jewels {
                let mut sock_el = BytesStart::new("Socket");
                sock_el.push_attribute(("nodeId", ib.fmt_u32(node_id)));
                sock_el.push_attribute(("itemId", ib.fmt_u32(item_id)));
                writer
                    .write_event(Event::Empty(sock_el))
                    .map_err(xml_write_err)?;
            }
            writer
                .write_event(Event::End(BytesEnd::new("Sockets")))
                .map_err(xml_write_err)?;
        }

        writer
            .write_event(Event::Start(BytesStart::new("Overrides")))
            .map_err(xml_write_err)?;
        for (&node_id, &effect_id) in &spec.tree.variants {
            let mut var_el = BytesStart::new("VariantOverride");
            var_el.push_attribute(("nodeId", ib.fmt_u32(node_id)));
            var_el.push_attribute(("effectId", ib.fmt_u32(effect_id)));
            writer
                .write_event(Event::Empty(var_el))
                .map_err(xml_write_err)?;
        }
        {
            let str_csv = join_u32_slice(&str_nodes);
            let dex_csv = join_u32_slice(&dex_nodes);
            let int_csv = join_u32_slice(&int_nodes);
            let mut attr_el = BytesStart::new("AttributeOverride");
            attr_el.push_attribute(("strNodes", str_csv.as_str()));
            attr_el.push_attribute(("dexNodes", dex_csv.as_str()));
            attr_el.push_attribute(("intNodes", int_csv.as_str()));
            writer
                .write_event(Event::Empty(attr_el))
                .map_err(xml_write_err)?;
        }
        writer
            .write_event(Event::End(BytesEnd::new("Overrides")))
            .map_err(xml_write_err)?;
        writer
            .write_event(Event::End(BytesEnd::new("Spec")))
            .map_err(xml_write_err)?;
        writer
            .write_event(Event::End(BytesEnd::new("Tree")))
            .map_err(xml_write_err)?;
    }

    {
        let mut skills_el = BytesStart::new("Skills");
        skills_el.push_attribute(("activeSkillSet", "1"));
        skills_el.push_attribute(("defaultGemLevel", "normalMaximum"));
        skills_el.push_attribute(("defaultGemQuality", "0"));
        skills_el.push_attribute(("sortGemsByDPS", "true"));
        skills_el.push_attribute(("showSupportGemTypes", "ALL"));
        skills_el.push_attribute(("sortGemsByDPSField", "CombinedDPS"));
        skills_el.push_attribute(("showLegacyGems", "false"));
        writer
            .write_event(Event::Start(skills_el))
            .map_err(xml_write_err)?;

        let mut skill_set_el = BytesStart::new("SkillSet");
        skill_set_el.push_attribute(("id", "1"));
        writer
            .write_event(Event::Start(skill_set_el))
            .map_err(xml_write_err)?;

        for group in &spec.skills {
            let (set1, set2, set3) = if group.sets.is_empty() {
                (true, true, true)
            } else {
                (
                    group.sets.contains(&1),
                    group.sets.contains(&2),
                    group.sets.contains(&3),
                )
            };
            let main_active = group.main_active_skill.max(1);
            let mut skill_el = BytesStart::new("Skill");
            skill_el.push_attribute(("enabled", bool_str(group.enabled)));
            skill_el.push_attribute(("set1", bool_str(set1)));
            skill_el.push_attribute(("set2", bool_str(set2)));
            skill_el.push_attribute(("set3", bool_str(set3)));
            skill_el.push_attribute(("includeInFullDPS", bool_str(group.full_dps)));
            skill_el.push_attribute(("mainActiveSkill", ib.fmt_u32(main_active)));
            skill_el.push_attribute(("mainActiveSkillCalcs", ib.fmt_u32(main_active)));
            if let Some(label) = group.label.as_deref() {
                skill_el.push_attribute(("label", label));
            }
            if let Some(slot) = group.slot.as_deref() {
                skill_el.push_attribute(("slot", slot));
            }
            if let Some(source) = group.source.as_deref() {
                skill_el.push_attribute(("source", source));
            }
            if let Some(gc) = group.group_count {
                skill_el.push_attribute(("groupCount", ib.fmt_u32(gc)));
            }

            if group.gems.is_empty() {
                writer
                    .write_event(Event::Empty(skill_el))
                    .map_err(xml_write_err)?;
            } else {
                writer
                    .write_event(Event::Start(skill_el))
                    .map_err(xml_write_err)?;
                for gem in &group.gems {
                    write_gem_xml(&mut writer, gem, &mut ib)?;
                }
                writer
                    .write_event(Event::End(BytesEnd::new("Skill")))
                    .map_err(xml_write_err)?;
            }
        }

        writer
            .write_event(Event::End(BytesEnd::new("SkillSet")))
            .map_err(xml_write_err)?;
        writer
            .write_event(Event::End(BytesEnd::new("Skills")))
            .map_err(xml_write_err)?;
    }

    {
        let mut items_el = BytesStart::new("Items");
        items_el.push_attribute(("activeItemSet", "1"));
        items_el.push_attribute(("weaponSet", ib.fmt_u8(spec.character.weapon_set)));
        items_el.push_attribute(("showStatDifferences", "true"));
        writer
            .write_event(Event::Start(items_el))
            .map_err(xml_write_err)?;

        const ALT_ATTRS: [&str; 5] = [
            "variantAlt",
            "variantAlt2",
            "variantAlt3",
            "variantAlt4",
            "variantAlt5",
        ];

        for (idx, item) in spec.items.iter().enumerate() {
            let mut item_el = BytesStart::new("Item");
            item_el.push_attribute(("id", ib.fmt_usize(idx + 1)));
            if let Some(v) = item.variant {
                item_el.push_attribute(("variant", ib.fmt_u32(v)));
            }
            for (alt_idx, &alt_val) in item.variant_alts.iter().take(ALT_ATTRS.len()).enumerate() {
                item_el.push_attribute((ALT_ATTRS[alt_idx], ib.fmt_u32(alt_val)));
            }
            writer
                .write_event(Event::Start(item_el))
                .map_err(xml_write_err)?;

            normalize_item_raw_into(&item.raw, &mut text_buf, true);
            writer
                .write_event(Event::Text(BytesText::new(&text_buf)))
                .map_err(xml_write_err)?;
            writer
                .write_event(Event::End(BytesEnd::new("Item")))
                .map_err(xml_write_err)?;
        }

        let mut item_set_el = BytesStart::new("ItemSet");
        item_set_el.push_attribute(("id", "1"));
        item_set_el.push_attribute(("title", "Default"));
        item_set_el.push_attribute(("weaponSet", ib.fmt_u8(spec.character.weapon_set)));
        writer
            .write_event(Event::Start(item_set_el))
            .map_err(xml_write_err)?;

        for (idx, item) in spec.items.iter().enumerate() {
            if let Some(slot_name) = item.slot.as_deref().filter(|s| !s.is_empty()) {
                let mut slot_el = BytesStart::new("Slot");
                slot_el.push_attribute(("name", slot_name));
                slot_el.push_attribute(("itemId", ib.fmt_usize(idx + 1)));
                if item.active {
                    slot_el.push_attribute(("active", "true"));
                }
                if let Some(note) = item.note.as_deref() {
                    slot_el.push_attribute(("note", note));
                }
                writer
                    .write_event(Event::Empty(slot_el))
                    .map_err(xml_write_err)?;
            }
        }

        for (slot_name, rune_name) in &spec.runes {
            let mut rune_el = BytesStart::new("RuneSlot");
            rune_el.push_attribute(("slotName", slot_name.as_str()));
            rune_el.push_attribute(("runeName", rune_name.as_str()));
            writer
                .write_event(Event::Empty(rune_el))
                .map_err(xml_write_err)?;
        }

        writer
            .write_event(Event::End(BytesEnd::new("ItemSet")))
            .map_err(xml_write_err)?;
        writer
            .write_event(Event::End(BytesEnd::new("Items")))
            .map_err(xml_write_err)?;
    }

    {
        let mut cfg_el = BytesStart::new("Config");
        cfg_el.push_attribute(("activeConfigSet", "1"));
        writer
            .write_event(Event::Start(cfg_el))
            .map_err(xml_write_err)?;

        let mut cfg_set_el = BytesStart::new("ConfigSet");
        cfg_set_el.push_attribute(("id", "1"));
        cfg_set_el.push_attribute(("title", "Default"));
        writer
            .write_event(Event::Start(cfg_set_el))
            .map_err(xml_write_err)?;

        for (name, value) in &merged_config {
            let mut inp_el = BytesStart::new("Input");
            inp_el.push_attribute(("name", *name));
            match *value {
                EffectiveConfigVal::Bool(b) => inp_el.push_attribute(("boolean", bool_str(b))),
                EffectiveConfigVal::Int(i) => inp_el.push_attribute(("number", ib.fmt_i64(i))),
                EffectiveConfigVal::Float(f) => {
                    let s = format_number_for_pob(f);
                    inp_el.push_attribute(("number", s.as_str()));
                }
                EffectiveConfigVal::Str(s) => inp_el.push_attribute(("string", s)),
            }
            writer
                .write_event(Event::Empty(inp_el))
                .map_err(xml_write_err)?;
        }

        for block in &spec.custom_modifier_blocks {
            normalize_custom_mod_text_into(&block.text, &mut text_buf, true);
            if text_buf.is_empty() {
                continue;
            }
            let title = if block.title.is_empty() {
                "Default"
            } else {
                block.title.as_str()
            };
            let mut blk_el = BytesStart::new("CustomModifierBlock");
            blk_el.push_attribute(("enabled", bool_str(block.enabled)));
            blk_el.push_attribute(("title", title));
            writer
                .write_event(Event::Start(blk_el))
                .map_err(xml_write_err)?;
            writer
                .write_event(Event::Text(BytesText::new(&text_buf)))
                .map_err(xml_write_err)?;
            writer
                .write_event(Event::End(BytesEnd::new("CustomModifierBlock")))
                .map_err(xml_write_err)?;
        }

        writer
            .write_event(Event::End(BytesEnd::new("ConfigSet")))
            .map_err(xml_write_err)?;
        writer
            .write_event(Event::End(BytesEnd::new("Config")))
            .map_err(xml_write_err)?;
    }

    writer
        .write_event(Event::End(BytesEnd::new("PathOfBuilding2")))
        .map_err(xml_write_err)?;

    let bytes = writer.into_inner().into_inner();
    let mut xml = String::from_utf8(bytes)
        .map_err(|e| BuildSpecError::XmlWrite(format!("UTF-8 encoding error: {e}")))?;
    if !xml.ends_with('\n') {
        xml.push('\n');
    }
    Ok(xml)
}

fn write_gem_xml(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    gem: &GemSpec,
    ib: &mut IntBuf,
) -> Result<(), BuildSpecError> {
    let mut gem_el = BytesStart::new("Gem");
    if !gem.id.trim().is_empty() {
        gem_el.push_attribute(("gemId", gem.id.as_str()));
    }
    if let Some(skill_id) = gem.skill_id.as_deref().filter(|s| !s.trim().is_empty()) {
        gem_el.push_attribute(("skillId", skill_id));
    }
    if let Some(name_spec) = gem.name_spec.as_deref().filter(|s| !s.is_empty()) {
        gem_el.push_attribute(("nameSpec", name_spec));
    }
    if let Some(var_id) = gem.variant_id.as_deref() {
        gem_el.push_attribute(("variantId", var_id));
    }
    gem_el.push_attribute(("level", ib.fmt_u32(gem.level.max(1))));
    gem_el.push_attribute(("quality", ib.fmt_u32(gem.quality)));
    gem_el.push_attribute(("enabled", bool_str(gem.enabled)));
    if !gem.enable_global1 {
        gem_el.push_attribute(("enableGlobal1", "false"));
    }
    if gem.enable_global2 {
        gem_el.push_attribute(("enableGlobal2", "true"));
    }
    gem_el.push_attribute(("count", ib.fmt_u32(gem.count.unwrap_or(1))));
    if gem.corrupted {
        gem_el.push_attribute(("corrupted", "true"));
    }
    if gem.corrupt_level != 0 {
        gem_el.push_attribute(("corruptLevel", ib.fmt_i32(gem.corrupt_level)));
    }
    if let Some(part) = gem.skill_part {
        gem_el.push_attribute(("skillPart", ib.fmt_u32(part)));
    }
    if let Some(part) = gem.skill_part_calcs {
        gem_el.push_attribute(("skillPartCalcs", ib.fmt_u32(part)));
    }
    if let Some(stage) = gem.skill_stage_count {
        gem_el.push_attribute(("skillStageCount", ib.fmt_u32(stage)));
    }
    if let Some(stage) = gem.skill_stage_count_calcs {
        gem_el.push_attribute(("skillStageCountCalcs", ib.fmt_u32(stage)));
    }
    if let Some(mine) = gem.skill_mine_count {
        gem_el.push_attribute(("skillMineCount", ib.fmt_u32(mine)));
    }
    if let Some(mine) = gem.skill_mine_count_calcs {
        gem_el.push_attribute(("skillMineCountCalcs", ib.fmt_u32(mine)));
    }
    if let Some(minion) = gem.skill_minion.as_deref() {
        gem_el.push_attribute(("skillMinion", minion));
    }
    if let Some(minion) = gem.skill_minion_calcs.as_deref() {
        gem_el.push_attribute(("skillMinionCalcs", minion));
    }
    if let Some(set_id) = gem.skill_minion_item_set {
        gem_el.push_attribute(("skillMinionItemSet", ib.fmt_u32(set_id)));
    }
    if let Some(set_id) = gem.skill_minion_item_set_calcs {
        gem_el.push_attribute(("skillMinionItemSetCalcs", ib.fmt_u32(set_id)));
    }
    if let Some(ms) = gem.skill_minion_skill {
        gem_el.push_attribute(("skillMinionSkill", ib.fmt_u32(ms)));
    }
    if let Some(ms) = gem.skill_minion_skill_calcs {
        gem_el.push_attribute(("skillMinionSkillCalcs", ib.fmt_u32(ms)));
    }
    if let Some(note) = gem.note.as_deref() {
        gem_el.push_attribute(("note", note));
    }

    let has_children = !gem.stat_set.is_empty()
        || !gem.stat_set_calcs.is_empty()
        || !gem.minion_skill_stat_set_lookup.is_empty()
        || !gem.minion_skill_stat_set_lookup_calcs.is_empty();

    if !has_children {
        writer
            .write_event(Event::Empty(gem_el))
            .map_err(xml_write_err)?;
        return Ok(());
    }

    writer
        .write_event(Event::Start(gem_el))
        .map_err(xml_write_err)?;
    for (ge, &idx) in &gem.stat_set {
        let mut el = BytesStart::new("StatSetIndex");
        el.push_attribute(("grantedEffect", ge.as_str()));
        el.push_attribute(("index", ib.fmt_u32(idx)));
        writer
            .write_event(Event::Empty(el))
            .map_err(xml_write_err)?;
    }
    for (ge, &idx) in &gem.stat_set_calcs {
        let mut el = BytesStart::new("StatSetCalcsIndex");
        el.push_attribute(("grantedEffect", ge.as_str()));
        el.push_attribute(("index", ib.fmt_u32(idx)));
        writer
            .write_event(Event::Empty(el))
            .map_err(xml_write_err)?;
    }
    for (ge, map) in &gem.minion_skill_stat_set_lookup {
        write_minion_lookup_xml(writer, "MinionSkillIndexLookup", ge, map, ib)?;
    }
    for (ge, map) in &gem.minion_skill_stat_set_lookup_calcs {
        write_minion_lookup_xml(writer, "MinionSkillIndexLookupCalcs", ge, map, ib)?;
    }
    writer
        .write_event(Event::End(BytesEnd::new("Gem")))
        .map_err(xml_write_err)
}

fn write_minion_lookup_xml(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    tag: &str,
    granted_effect: &str,
    map: &BTreeMap<u32, u32>,
    ib: &mut IntBuf,
) -> Result<(), BuildSpecError> {
    let mut el = BytesStart::new(tag);
    el.push_attribute(("grantedEffect", granted_effect));
    writer
        .write_event(Event::Start(el))
        .map_err(xml_write_err)?;
    for (&skill_idx, &stat_idx) in map {
        let mut map_el = BytesStart::new("MinionSkillIndexMap");
        map_el.push_attribute(("skillIndex", ib.fmt_u32(skill_idx)));
        map_el.push_attribute(("statSetIndex", ib.fmt_u32(stat_idx)));
        writer
            .write_event(Event::Empty(map_el))
            .map_err(xml_write_err)?;
    }
    writer
        .write_event(Event::End(BytesEnd::new(tag)))
        .map_err(xml_write_err)
}

#[derive(Clone, Copy)]
enum EffectiveConfigVal<'a> {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(&'a str),
}

impl<'a> EffectiveConfigVal<'a> {
    fn from_config_value(v: &'a ConfigValue) -> Self {
        match v {
            ConfigValue::Bool(b) => Self::Bool(*b),
            ConfigValue::Int(i) => Self::Int(*i),
            ConfigValue::Float(f) => Self::Float(*f),
            ConfigValue::String(s) => Self::Str(s.as_str()),
        }
    }
}

fn build_effective_config<'a>(
    spec: &'a BuildSpec,
    milestone: &'a MilestoneContext,
    apply_uptime_claims: bool,
) -> Result<BTreeMap<&'a str, EffectiveConfigVal<'a>>, BuildSpecError> {
    let mut map: BTreeMap<&'a str, EffectiveConfigVal<'a>> = BTreeMap::new();

    map.insert(
        "resistancePenalty",
        EffectiveConfigVal::Int(i64::from(milestone.resistance_penalty)),
    );
    map.insert(
        "enemyIsBoss",
        EffectiveConfigVal::Str(milestone.enemy_is_boss.as_str()),
    );
    for (quest_key, &enabled) in &milestone.quest_rewards {
        map.insert(quest_key.as_str(), EffectiveConfigVal::Bool(enabled));
    }

    for (k, v) in &spec.config {
        map.insert(k.as_str(), EffectiveConfigVal::from_config_value(v));
    }

    if apply_uptime_claims {
        for claim in &spec.uptime_claims {
            map.insert(
                claim.var.as_str(),
                EffectiveConfigVal::from_config_value(&claim.value),
            );
        }
    }

    for choice_key in milestone.future_act_quest_choices() {
        map.insert(choice_key, EffectiveConfigVal::Str("None"));
    }

    for (&name, &value) in &map {
        if let EffectiveConfigVal::Float(f) = value
            && !f.is_finite()
        {
            return Err(BuildSpecError::NonFiniteConfigFloat {
                name: name.to_string(),
                value: f.to_string(),
            });
        }
    }

    Ok(map)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Root,
    Build,
    Tree,
    Spec,
    SpecSockets,
    SpecOverrides,
    Skills,
    SkillSet,
    Skill,
    Gem,
    MinionSkillIndexLookup,
    MinionSkillIndexLookupCalcs,
    Items,
    Item,
    ItemSet,
    Config,
    ConfigSet,
    CustomModifierBlock,
    Ignored,
}

/// Parse a PoB2 `<PathOfBuilding2>` save XML document back into a `BuildSpec`.
pub fn xml_to_buildspec(xml: &str) -> Result<BuildSpec, BuildSpecError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut stack: Vec<Section> = Vec::with_capacity(16);
    let mut saw_root = false;

    let mut build_level: u8 = 1;
    let mut build_class_name: Option<String> = None;
    let mut build_ascend_name: Option<String> = None;
    let mut build_main_socket_group: u32 = 1;
    let mut spectres: Vec<String> = Vec::new();
    let mut beast_companions: Vec<String> = Vec::new();

    let mut active_spec_idx: usize = 1;
    let mut specs: Vec<ParsedSpecXml> = Vec::new();
    let mut cur_spec: Option<ParsedSpecXml> = None;

    let mut active_skill_set_id: u32 = 1;
    let mut skill_sets: Vec<ParsedSkillSetXml> = Vec::new();
    let mut legacy_skills: Vec<SkillGroup> = Vec::new();
    let mut cur_skill_set: Option<ParsedSkillSetXml> = None;
    let mut cur_skill: Option<SkillGroup> = None;
    let mut cur_skill_removed = false;
    let mut cur_gem: Option<GemSpec> = None;
    let mut cur_minion_lookup_ge: Option<String> = None;

    let mut active_item_set_id: u32 = 1;
    let mut items_weapon_set: Option<u8> = None;
    let mut parsed_items: Vec<ParsedItemXml> = Vec::new();
    let mut cur_item: Option<ParsedItemXml> = None;
    let mut cur_item_text = String::new();
    let mut item_sets: Vec<ParsedItemSetXml> = Vec::new();
    let mut legacy_slots: Vec<ParsedSlotXml> = Vec::new();
    let mut cur_item_set: Option<ParsedItemSetXml> = None;

    let mut active_config_set_id: u32 = 1;
    let mut config_sets: Vec<ParsedConfigSetXml> = Vec::new();
    let mut legacy_inputs: BTreeMap<String, ConfigValue> = BTreeMap::new();
    let mut legacy_custom_mod_blocks: Vec<CustomModifierBlock> = Vec::new();
    let mut cur_config_set: Option<ParsedConfigSetXml> = None;
    let mut cur_custom_mod: Option<(String, bool)> = None;
    let mut cur_custom_mod_text = String::new();

    let mut buf = Vec::with_capacity(1024);

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let name_bytes = e.name();
                let tag = std::str::from_utf8(name_bytes.as_ref()).map_err(|err| {
                    BuildSpecError::XmlParse(format!("invalid UTF-8 tag name: {err}"))
                })?;
                let parent = stack.last().copied();
                let next_section = match (parent, tag) {
                    (None, "PathOfBuilding2") => {
                        saw_root = true;
                        Section::Root
                    }
                    (None, other) => {
                        return Err(BuildSpecError::InvalidXml(format!(
                            "expected <PathOfBuilding2> root element, found <{other}>"
                        )));
                    }
                    (Some(Section::Root), "Build") => {
                        apply_build_attrs(
                            e,
                            &reader,
                            &mut build_level,
                            &mut build_class_name,
                            &mut build_ascend_name,
                            &mut build_main_socket_group,
                        )?;
                        Section::Build
                    }
                    (Some(Section::Build), "Spectre") => {
                        if let Some(id) = attr_non_empty_string(e, &reader, "id")? {
                            spectres.push(id);
                        }
                        Section::Ignored
                    }
                    (Some(Section::Build), "BeastCompanion") => {
                        if let Some(id) = attr_non_empty_string(e, &reader, "id")? {
                            beast_companions.push(id);
                        }
                        Section::Ignored
                    }
                    (Some(Section::Root), "Tree") => {
                        if let Some(v) = attr_usize(e, &reader, "activeSpec")? {
                            active_spec_idx = v;
                        }
                        Section::Tree
                    }
                    (Some(Section::Tree), "Spec") | (Some(Section::Root), "Spec") => {
                        cur_spec = Some(parse_spec_attrs(e, &reader)?);
                        Section::Spec
                    }
                    (Some(Section::Spec), "Sockets") => Section::SpecSockets,
                    (Some(Section::Spec), "Overrides") => Section::SpecOverrides,
                    (Some(Section::Spec), tag) if tag.starts_with("WeaponSet") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_weapon_set_tag(tag, e, &reader, spec)?;
                        }
                        Section::Ignored
                    }
                    (Some(Section::SpecSockets), "Socket") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_socket_attrs(e, &reader, spec)?;
                        }
                        Section::Ignored
                    }
                    (Some(Section::SpecOverrides), "AttributeOverride") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_attribute_override_attrs(e, &reader, spec)?;
                        }
                        Section::Ignored
                    }
                    (Some(Section::SpecOverrides), "VariantOverride") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_variant_override_attrs(e, &reader, spec)?;
                        }
                        Section::Ignored
                    }
                    (Some(Section::Root), "Skills") => {
                        if let Some(v) = attr_u32(e, &reader, "activeSkillSet")? {
                            active_skill_set_id = v;
                        }
                        Section::Skills
                    }
                    (Some(Section::Skills), "SkillSet") => {
                        let id = attr_u32(e, &reader, "id")?.unwrap_or(1);
                        cur_skill_set = Some(ParsedSkillSetXml {
                            id,
                            skills: Vec::new(),
                        });
                        Section::SkillSet
                    }
                    (Some(Section::Skills), "Skill") | (Some(Section::SkillSet), "Skill") => {
                        let (skill, removed) = parse_skill_attrs(e, &reader)?;
                        cur_skill_removed = removed;
                        cur_skill = Some(skill);
                        Section::Skill
                    }
                    (Some(Section::Skill), "Gem") => {
                        cur_gem = Some(parse_gem_attrs(e, &reader)?);
                        Section::Gem
                    }
                    (Some(Section::Gem), "StatSetIndex") => {
                        if let Some(gem) = cur_gem.as_mut() {
                            apply_stat_set_attrs(e, &reader, &mut gem.stat_set)?;
                        }
                        Section::Ignored
                    }
                    (Some(Section::Gem), "StatSetCalcsIndex") => {
                        if let Some(gem) = cur_gem.as_mut() {
                            apply_stat_set_attrs(e, &reader, &mut gem.stat_set_calcs)?;
                        }
                        Section::Ignored
                    }
                    (Some(Section::Gem), "MinionSkillIndexLookup") => {
                        cur_minion_lookup_ge = attr_non_empty_string(e, &reader, "grantedEffect")?;
                        Section::MinionSkillIndexLookup
                    }
                    (Some(Section::Gem), "MinionSkillIndexLookupCalcs") => {
                        cur_minion_lookup_ge = attr_non_empty_string(e, &reader, "grantedEffect")?;
                        Section::MinionSkillIndexLookupCalcs
                    }
                    (Some(Section::MinionSkillIndexLookup), "MinionSkillIndexMap") => {
                        if let (Some(gem), Some(ge)) =
                            (cur_gem.as_mut(), cur_minion_lookup_ge.as_deref())
                        {
                            apply_minion_skill_map_attrs(
                                e,
                                &reader,
                                ge,
                                &mut gem.minion_skill_stat_set_lookup,
                            )?;
                        }
                        Section::Ignored
                    }
                    (Some(Section::MinionSkillIndexLookupCalcs), "MinionSkillIndexMap") => {
                        if let (Some(gem), Some(ge)) =
                            (cur_gem.as_mut(), cur_minion_lookup_ge.as_deref())
                        {
                            apply_minion_skill_map_attrs(
                                e,
                                &reader,
                                ge,
                                &mut gem.minion_skill_stat_set_lookup_calcs,
                            )?;
                        }
                        Section::Ignored
                    }
                    (Some(Section::Root), "Items") => {
                        let (active_id, ws) = parse_items_header_attrs(e, &reader)?;
                        if let Some(v) = active_id {
                            active_item_set_id = v;
                        }
                        items_weapon_set = ws;
                        Section::Items
                    }
                    (Some(Section::Items), "Item") => {
                        cur_item = Some(parse_item_attrs(e, &reader)?);
                        cur_item_text.clear();
                        Section::Item
                    }
                    (Some(Section::Items), "ItemSet") => {
                        cur_item_set = Some(parse_item_set_attrs(e, &reader)?);
                        Section::ItemSet
                    }
                    (Some(Section::Items), "Slot") => {
                        if let Some(slot) = parse_slot_attrs(e, &reader)? {
                            legacy_slots.push(slot);
                        }
                        Section::Ignored
                    }
                    (Some(Section::ItemSet), "Slot") => {
                        if let (Some(set), Some(slot)) =
                            (cur_item_set.as_mut(), parse_slot_attrs(e, &reader)?)
                        {
                            set.slots.push(slot);
                        }
                        Section::Ignored
                    }
                    (Some(Section::ItemSet), "RuneSlot") => {
                        if let Some(set) = cur_item_set.as_mut() {
                            apply_rune_slot_attrs(e, &reader, &mut set.runes)?;
                        }
                        Section::Ignored
                    }
                    (Some(Section::Root), "Config") => {
                        if let Some(v) = attr_u32(e, &reader, "activeConfigSet")? {
                            active_config_set_id = v;
                        }
                        Section::Config
                    }
                    (Some(Section::Config), "ConfigSet") => {
                        let id = attr_u32(e, &reader, "id")?.unwrap_or(1);
                        cur_config_set = Some(ParsedConfigSetXml {
                            id,
                            inputs: BTreeMap::new(),
                            custom_modifier_blocks: Vec::new(),
                        });
                        Section::ConfigSet
                    }
                    (Some(Section::Config), "Input") => {
                        apply_config_input_attrs(e, &reader, &mut legacy_inputs)?;
                        Section::Ignored
                    }
                    (Some(Section::ConfigSet), "Input") => {
                        if let Some(set) = cur_config_set.as_mut() {
                            apply_config_input_attrs(e, &reader, &mut set.inputs)?;
                        }
                        Section::Ignored
                    }
                    (Some(Section::Config), "CustomModifierBlock")
                    | (Some(Section::ConfigSet), "CustomModifierBlock") => {
                        cur_custom_mod = Some(parse_custom_mod_attrs(e, &reader)?);
                        cur_custom_mod_text.clear();
                        Section::CustomModifierBlock
                    }
                    _ => Section::Ignored,
                };
                stack.push(next_section);
            }
            Ok(Event::Empty(ref e)) => {
                let name_bytes = e.name();
                let tag = std::str::from_utf8(name_bytes.as_ref()).map_err(|err| {
                    BuildSpecError::XmlParse(format!("invalid UTF-8 tag name: {err}"))
                })?;
                let parent = stack.last().copied();
                match (parent, tag) {
                    (None, "PathOfBuilding2") => {
                        saw_root = true;
                    }
                    (None, other) => {
                        return Err(BuildSpecError::InvalidXml(format!(
                            "expected <PathOfBuilding2> root element, found <{other}/>"
                        )));
                    }
                    (Some(Section::Root), "Build") => {
                        apply_build_attrs(
                            e,
                            &reader,
                            &mut build_level,
                            &mut build_class_name,
                            &mut build_ascend_name,
                            &mut build_main_socket_group,
                        )?;
                    }
                    (Some(Section::Build), "Spectre") => {
                        if let Some(id) = attr_non_empty_string(e, &reader, "id")? {
                            spectres.push(id);
                        }
                    }
                    (Some(Section::Build), "BeastCompanion") => {
                        if let Some(id) = attr_non_empty_string(e, &reader, "id")? {
                            beast_companions.push(id);
                        }
                    }
                    (Some(Section::Tree), "Spec") | (Some(Section::Root), "Spec") => {
                        specs.push(parse_spec_attrs(e, &reader)?);
                    }
                    (Some(Section::Spec), tag) if tag.starts_with("WeaponSet") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_weapon_set_tag(tag, e, &reader, spec)?;
                        }
                    }
                    (Some(Section::SpecSockets), "Socket") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_socket_attrs(e, &reader, spec)?;
                        }
                    }
                    (Some(Section::SpecOverrides), "AttributeOverride") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_attribute_override_attrs(e, &reader, spec)?;
                        }
                    }
                    (Some(Section::SpecOverrides), "VariantOverride") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_variant_override_attrs(e, &reader, spec)?;
                        }
                    }
                    (Some(Section::Skills), "Skill") => {
                        let (skill, removed) = parse_skill_attrs(e, &reader)?;
                        if !removed {
                            legacy_skills.push(skill);
                        }
                    }
                    (Some(Section::SkillSet), "Skill") => {
                        let (skill, removed) = parse_skill_attrs(e, &reader)?;
                        if !removed && let Some(set) = cur_skill_set.as_mut() {
                            set.skills.push(skill);
                        }
                    }
                    (Some(Section::Skill), "Gem") => {
                        if let Some(skill) = cur_skill.as_mut() {
                            skill.gems.push(parse_gem_attrs(e, &reader)?);
                        }
                    }
                    (Some(Section::Gem), "StatSetIndex") => {
                        if let Some(gem) = cur_gem.as_mut() {
                            apply_stat_set_attrs(e, &reader, &mut gem.stat_set)?;
                        }
                    }
                    (Some(Section::Gem), "StatSetCalcsIndex") => {
                        if let Some(gem) = cur_gem.as_mut() {
                            apply_stat_set_attrs(e, &reader, &mut gem.stat_set_calcs)?;
                        }
                    }
                    (Some(Section::MinionSkillIndexLookup), "MinionSkillIndexMap") => {
                        if let (Some(gem), Some(ge)) =
                            (cur_gem.as_mut(), cur_minion_lookup_ge.as_deref())
                        {
                            apply_minion_skill_map_attrs(
                                e,
                                &reader,
                                ge,
                                &mut gem.minion_skill_stat_set_lookup,
                            )?;
                        }
                    }
                    (Some(Section::MinionSkillIndexLookupCalcs), "MinionSkillIndexMap") => {
                        if let (Some(gem), Some(ge)) =
                            (cur_gem.as_mut(), cur_minion_lookup_ge.as_deref())
                        {
                            apply_minion_skill_map_attrs(
                                e,
                                &reader,
                                ge,
                                &mut gem.minion_skill_stat_set_lookup_calcs,
                            )?;
                        }
                    }
                    (Some(Section::Items), "Slot") => {
                        if let Some(slot) = parse_slot_attrs(e, &reader)? {
                            legacy_slots.push(slot);
                        }
                    }
                    (Some(Section::ItemSet), "Slot") => {
                        if let (Some(set), Some(slot)) =
                            (cur_item_set.as_mut(), parse_slot_attrs(e, &reader)?)
                        {
                            set.slots.push(slot);
                        }
                    }
                    (Some(Section::ItemSet), "RuneSlot") => {
                        if let Some(set) = cur_item_set.as_mut() {
                            apply_rune_slot_attrs(e, &reader, &mut set.runes)?;
                        }
                    }
                    (Some(Section::Config), "Input") => {
                        apply_config_input_attrs(e, &reader, &mut legacy_inputs)?;
                    }
                    (Some(Section::ConfigSet), "Input") => {
                        if let Some(set) = cur_config_set.as_mut() {
                            apply_config_input_attrs(e, &reader, &mut set.inputs)?;
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(ref e)) => match stack.last().copied() {
                Some(Section::Item) => {
                    let text = e.unescape().map_err(|err| {
                        BuildSpecError::XmlParse(format!("failed to unescape item text: {err}"))
                    })?;
                    cur_item_text.push_str(&text);
                }
                Some(Section::CustomModifierBlock) => {
                    let text = e.unescape().map_err(|err| {
                        BuildSpecError::XmlParse(format!(
                            "failed to unescape custom modifier text: {err}"
                        ))
                    })?;
                    cur_custom_mod_text.push_str(&text);
                }
                _ => {}
            },
            Ok(Event::CData(ref e)) => match stack.last().copied() {
                Some(Section::Item) => {
                    let text = std::str::from_utf8(e.as_ref()).map_err(|err| {
                        BuildSpecError::XmlParse(format!("invalid UTF-8 in CDATA: {err}"))
                    })?;
                    cur_item_text.push_str(text);
                }
                Some(Section::CustomModifierBlock) => {
                    let text = std::str::from_utf8(e.as_ref()).map_err(|err| {
                        BuildSpecError::XmlParse(format!("invalid UTF-8 in CDATA: {err}"))
                    })?;
                    cur_custom_mod_text.push_str(text);
                }
                _ => {}
            },
            Ok(Event::End(_)) => {
                if let Some(popped) = stack.pop() {
                    match popped {
                        Section::Spec => {
                            if let Some(spec) = cur_spec.take() {
                                specs.push(spec);
                            }
                        }
                        Section::MinionSkillIndexLookup | Section::MinionSkillIndexLookupCalcs => {
                            cur_minion_lookup_ge = None;
                        }
                        Section::Gem => {
                            if let (Some(skill), Some(gem)) = (cur_skill.as_mut(), cur_gem.take()) {
                                skill.gems.push(gem);
                            }
                        }
                        Section::Skill => {
                            if let Some(skill) = cur_skill.take()
                                && !cur_skill_removed
                            {
                                if let Some(set) = cur_skill_set.as_mut() {
                                    set.skills.push(skill);
                                } else {
                                    legacy_skills.push(skill);
                                }
                            }
                            cur_skill_removed = false;
                        }
                        Section::SkillSet => {
                            if let Some(set) = cur_skill_set.take() {
                                skill_sets.push(set);
                            }
                        }
                        Section::Item => {
                            if let Some(mut item) = cur_item.take() {
                                normalize_item_raw_into(&cur_item_text, &mut item.raw, false);
                                parsed_items.push(item);
                            }
                            cur_item_text.clear();
                        }
                        Section::ItemSet => {
                            if let Some(set) = cur_item_set.take() {
                                item_sets.push(set);
                            }
                        }
                        Section::CustomModifierBlock => {
                            if let Some((title, enabled)) = cur_custom_mod.take() {
                                let mut normalized = String::new();
                                normalize_custom_mod_text_into(
                                    &cur_custom_mod_text,
                                    &mut normalized,
                                    false,
                                );
                                if !normalized.is_empty() {
                                    let block = CustomModifierBlock {
                                        title,
                                        enabled,
                                        text: normalized,
                                    };
                                    if let Some(set) = cur_config_set.as_mut() {
                                        set.custom_modifier_blocks.push(block);
                                    } else {
                                        legacy_custom_mod_blocks.push(block);
                                    }
                                }
                            }
                            cur_custom_mod_text.clear();
                        }
                        Section::ConfigSet => {
                            if let Some(set) = cur_config_set.take() {
                                config_sets.push(set);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(err) => {
                return Err(BuildSpecError::XmlParse(format!(
                    "XML parse error at byte {}: {err}",
                    reader.error_position()
                )));
            }
        }
        buf.clear();
    }

    if !saw_root {
        return Err(BuildSpecError::InvalidXml(
            "missing <PathOfBuilding2> root element".to_string(),
        ));
    }

    let mut active_spec = if specs.is_empty() {
        ParsedSpecXml::default()
    } else {
        let idx = active_spec_idx.saturating_sub(1).min(specs.len() - 1);
        specs.swap_remove(idx)
    };

    let class_info = active_spec
        .class_internal_id
        .and_then(lookup_class_by_id)
        .or_else(|| active_spec.class_id.and_then(lookup_class_by_id))
        .or_else(|| build_class_name.as_deref().and_then(lookup_class));

    let class_name = class_info
        .map(|c| c.name.to_string())
        .or(build_class_name)
        .ok_or_else(|| {
            BuildSpecError::InvalidXml("missing class information in <Build>/<Spec>".to_string())
        })?;

    let ascend_info = if let Some(ref internal_id) = active_spec.ascendancy_internal_id {
        if internal_id.is_empty() {
            None
        } else {
            lookup_ascendancy(internal_id)
        }
    } else if let Some(asc_id) = active_spec.ascend_class_id {
        if asc_id == 0 {
            None
        } else {
            lookup_ascendancy_by_legacy_id(&class_name, asc_id)
        }
    } else if let Some(ref asc_name) = build_ascend_name {
        if asc_name.is_empty() || asc_name.eq_ignore_ascii_case("None") {
            None
        } else {
            lookup_ascendancy_by_name(asc_name)
        }
    } else {
        None
    };

    let ascendancy = ascend_info
        .map(|a| a.internal_id.to_string())
        .or_else(|| {
            active_spec
                .ascendancy_internal_id
                .clone()
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();

    let ws1 = sorted_dedup_owned_u32(active_spec.weapon_set_1);
    let ws2 = sorted_dedup_owned_u32(active_spec.weapon_set_2);
    let ws3 = sorted_dedup_owned_u32(active_spec.weapon_set_3);
    let class_start = class_info.map(|c| c.start_node_id);
    let ascend_start = ascend_info.map(|a| a.start_node_id);

    active_spec.all_nodes.retain(|id| {
        ws1.binary_search(id).is_err()
            && ws2.binary_search(id).is_err()
            && ws3.binary_search(id).is_err()
            && Some(*id) != class_start
            && Some(*id) != ascend_start
    });
    let ws0 = sorted_dedup_owned_u32(active_spec.all_nodes);

    let mut skills: Vec<SkillGroup> =
        if let Some(pos) = skill_sets.iter().position(|s| s.id == active_skill_set_id) {
            skill_sets.swap_remove(pos).skills
        } else if !skill_sets.is_empty() {
            skill_sets.swap_remove(0).skills
        } else {
            legacy_skills
        }
        .into_iter()
        .filter(|group| !is_unmodified_generated_skill_group(group))
        .collect();

    let active_item_set =
        if let Some(pos) = item_sets.iter().position(|s| s.id == active_item_set_id) {
            item_sets.swap_remove(pos)
        } else if !item_sets.is_empty() {
            item_sets.swap_remove(0)
        } else {
            ParsedItemSetXml {
                id: 1,
                weapon_set: items_weapon_set,
                slots: legacy_slots,
                runes: BTreeMap::new(),
            }
        };

    let weapon_set = active_item_set
        .weapon_set
        .or(items_weapon_set)
        .unwrap_or(1)
        .clamp(1, 3);

    let mut id_to_index: HashMap<u32, usize> = HashMap::with_capacity(parsed_items.len());
    let mut items: Vec<ItemSpec> = Vec::with_capacity(parsed_items.len());
    for item in parsed_items {
        let key = format!("item-{}", item.id);
        let idx = items.len();
        id_to_index.insert(item.id, idx);
        items.push(ItemSpec {
            key,
            slot: None,
            raw: item.raw,
            active: false,
            note: None,
            variant: item.variant,
            variant_alts: item.variant_alts,
            build_enabler: false,
        });
    }

    for group in &mut skills {
        if let Some(ref src) = group.source
            && let Some(rest) = src.strip_prefix("Item:")
            && let Some((id_str, suffix)) = rest.split_once(':')
            && let Ok(old_id) = id_str.parse::<u32>()
            && let Some(&idx) = id_to_index.get(&old_id)
        {
            let new_id = (idx + 1) as u32;
            if new_id != old_id {
                group.source = Some(format!("Item:{new_id}:{suffix}"));
            }
        }
    }

    let mut dup_counter = 0usize;
    for slot in active_item_set.slots {
        if slot.item_id == 0 {
            continue;
        }
        if let Some(&idx) = id_to_index.get(&slot.item_id) {
            if items[idx].slot.is_none() {
                items[idx].slot = Some(slot.name);
                items[idx].active = slot.active;
                items[idx].note = slot.note;
            } else {
                dup_counter += 1;
                let mut cloned = items[idx].clone();
                cloned.key = format!("item-{}-dup-{dup_counter}", slot.item_id);
                cloned.slot = Some(slot.name);
                cloned.active = slot.active;
                cloned.note = slot.note;
                items.push(cloned);
            }
        }
    }

    let mut jewels = BTreeMap::new();
    for (node_id, item_id) in active_spec.sockets {
        if item_id > 0
            && let Some(&idx) = id_to_index.get(&item_id)
        {
            jewels.insert(node_id, items[idx].key.clone());
        }
    }

    let (config, custom_modifier_blocks) = if let Some(pos) = config_sets
        .iter()
        .position(|s| s.id == active_config_set_id)
    {
        let active_cfg = config_sets.swap_remove(pos);
        (active_cfg.inputs, active_cfg.custom_modifier_blocks)
    } else if !config_sets.is_empty() {
        let active_cfg = config_sets.swap_remove(0);
        (active_cfg.inputs, active_cfg.custom_modifier_blocks)
    } else {
        (legacy_inputs, legacy_custom_mod_blocks)
    };

    Ok(BuildSpec {
        meta: MetaSpec::default(),
        character: CharacterSpec {
            class: class_name,
            ascendancy,
            level: build_level.clamp(1, 100),
            main_socket_group: build_main_socket_group.max(1),
            weapon_set,
        },
        tree: TreeSpec {
            nodes: ws0,
            weapon_set_1: ws1,
            weapon_set_2: ws2,
            weapon_set_3: ws3,
            attributes: AttributeOverrides {
                str: sorted_dedup_owned_u32(active_spec.str_nodes),
                dex: sorted_dedup_owned_u32(active_spec.dex_nodes),
                int: sorted_dedup_owned_u32(active_spec.int_nodes),
            },
            variants: active_spec.variants,
            jewels,
            required: Vec::new(),
            allocation_order: Vec::new(),
            mastery_effects: active_spec.mastery_effects,
        },
        skills,
        items,
        runes: active_item_set.runes,
        starter_gear: StarterGearSpec::default(),
        objective: ObjectiveSpec::default(),
        answers: Vec::new(),
        config,
        custom_modifier_blocks,
        spectres,
        beast_companions,
        uptime_claims: Vec::new(),
    })
}

fn xml_write_err(err: std::io::Error) -> BuildSpecError {
    BuildSpecError::XmlWrite(err.to_string())
}

fn gem_has_user_overrides(gem: &GemSpec) -> bool {
    !gem.enabled
        || !gem.enable_global1
        || gem.count.is_some()
        || gem.skill_part.is_some()
        || gem.skill_part_calcs.is_some()
        || gem.skill_stage_count.is_some()
        || gem.skill_stage_count_calcs.is_some()
        || gem.skill_mine_count.is_some()
        || gem.skill_mine_count_calcs.is_some()
        || gem.skill_minion.is_some()
        || gem.skill_minion_calcs.is_some()
        || gem.skill_minion_item_set.is_some()
        || gem.skill_minion_item_set_calcs.is_some()
        || gem.skill_minion_skill.is_some()
        || gem.skill_minion_skill_calcs.is_some()
        || gem.corrupted
        || gem.corrupt_level != 0
        || !gem.stat_set.is_empty()
        || !gem.stat_set_calcs.is_empty()
        || !gem.minion_skill_stat_set_lookup.is_empty()
        || !gem.minion_skill_stat_set_lookup_calcs.is_empty()
        || gem.note.is_some()
}

fn is_unmodified_generated_skill_group(group: &SkillGroup) -> bool {
    let Some(ref source) = group.source else {
        return false;
    };
    if source.is_empty() {
        return false;
    }
    let expected_sets: &[u8] = match group.slot.as_deref() {
        Some("Weapon 1" | "Weapon 2") => &[1],
        Some("Weapon 1 Swap" | "Weapon 2 Swap") => &[2],
        Some("Weapon 1 Set 3" | "Weapon 2 Set 3") => &[3],
        _ => &[1, 2, 3],
    };
    group.gems.len() <= 1
        && group
            .gems
            .first()
            .is_none_or(|g| !gem_has_user_overrides(g))
        && group.label.is_none()
        && group.enabled
        && !group.full_dps
        && group.group_count.is_none_or(|c| c == 1)
        && group.main_active_skill == 1
        && group.sets.as_slice() == expected_sets
}
