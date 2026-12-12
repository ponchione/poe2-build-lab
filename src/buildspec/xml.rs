use std::collections::{BTreeMap, BTreeSet, HashMap};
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

    // Validate disjoint weapon-set node assignments and build combined sorted node list.
    let ws0: BTreeSet<u32> = spec.tree.nodes.iter().copied().collect();
    let ws1: BTreeSet<u32> = spec.tree.weapon_set_1.iter().copied().collect();
    let ws2: BTreeSet<u32> = spec.tree.weapon_set_2.iter().copied().collect();
    let ws3: BTreeSet<u32> = spec.tree.weapon_set_3.iter().copied().collect();

    check_disjoint_sets(&[(&ws0, 0), (&ws1, 1), (&ws2, 2), (&ws3, 3)])?;

    let mut all_nodes: BTreeSet<u32> = BTreeSet::new();
    all_nodes.insert(class_info.start_node_id);
    if let Some(asc) = ascend_info {
        all_nodes.insert(asc.start_node_id);
    }
    all_nodes.extend(&ws0);
    all_nodes.extend(&ws1);
    all_nodes.extend(&ws2);
    all_nodes.extend(&ws3);

    // Validate disjoint attribute overrides.
    let str_nodes: BTreeSet<u32> = spec.tree.attributes.str.iter().copied().collect();
    let dex_nodes: BTreeSet<u32> = spec.tree.attributes.dex.iter().copied().collect();
    let int_nodes: BTreeSet<u32> = spec.tree.attributes.int.iter().copied().collect();
    check_disjoint_attributes(&str_nodes, &dex_nodes, &int_nodes)?;

    // Validate item keys & unique occupied slots, and map item key -> 1-based PoB2 item id.
    let mut item_key_to_id: HashMap<&str, u32> = HashMap::with_capacity(spec.items.len());
    let mut slot_to_key: HashMap<&str, &str> = HashMap::with_capacity(spec.items.len());
    for (idx, item) in spec.items.iter().enumerate() {
        let id = (idx + 1) as u32;
        if item_key_to_id.insert(item.key.as_str(), id).is_some() {
            return Err(BuildSpecError::DuplicateItemKey {
                key: item.key.clone(),
            });
        }
        if let Some(slot_name) = item.slot.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && let Some(first_key) = slot_to_key.insert(slot_name, item.key.as_str())
        {
            return Err(BuildSpecError::DuplicateItemSlot {
                slot: slot_name.to_string(),
                first_key: first_key.to_string(),
                second_key: item.key.clone(),
            });
        }
    }

    // Resolve passive jewel sockets.
    let mut resolved_jewels: Vec<(u32, u32)> = Vec::with_capacity(spec.tree.jewels.len());
    for (&node_id, item_key) in &spec.tree.jewels {
        let &item_id =
            item_key_to_id
                .get(item_key.as_str())
                .ok_or_else(|| BuildSpecError::UnknownJewelItemKey {
                    node_id,
                    item_key: item_key.clone(),
                })?;
        resolved_jewels.push((node_id, item_id));
    }

    // Validate skills & gems up front before streaming XML.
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

    // Build and validate effective config (including finite float check and choice-quest resets)
    // before streaming XML.
    let merged_config = build_effective_config(spec, milestone, options.apply_uptime_claims)?;

    let mut writer = Writer::new_with_indent(Cursor::new(Vec::new()), b'\t', 1);

    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))
        .map_err(xml_write_err)?;

    writer
        .write_event(Event::Start(BytesStart::new("PathOfBuilding2")))
        .map_err(xml_write_err)?;

    // 1. <Build .../> (with optional <Spectre/> / <BeastCompanion/> children)
    {
        let level_s = spec.character.level.to_string();
        let main_group_s = spec.character.main_socket_group.max(1).to_string();
        let ascend_name = ascend_info.map_or("None", |a| a.display_name);

        let mut build_el = BytesStart::new("Build");
        build_el.push_attribute(("level", level_s.as_str()));
        build_el.push_attribute(("targetVersion", TARGET_VERSION));
        build_el.push_attribute(("className", class_info.name));
        build_el.push_attribute(("ascendClassName", ascend_name));
        build_el.push_attribute(("mainSocketGroup", main_group_s.as_str()));
        build_el.push_attribute(("viewMode", "TREE"));
        build_el.push_attribute(("characterLevelAutoMode", "false"));

        let spectres: Vec<&str> = spec
            .spectres
            .iter()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .collect();
        let beasts: Vec<&str> = spec
            .beast_companions
            .iter()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .collect();

        if spectres.is_empty() && beasts.is_empty() {
            writer
                .write_event(Event::Empty(build_el))
                .map_err(xml_write_err)?;
        } else {
            writer
                .write_event(Event::Start(build_el))
                .map_err(xml_write_err)?;
            for id in spectres {
                let mut el = BytesStart::new("Spectre");
                el.push_attribute(("id", id));
                writer.write_event(Event::Empty(el)).map_err(xml_write_err)?;
            }
            for id in beasts {
                let mut el = BytesStart::new("BeastCompanion");
                el.push_attribute(("id", id));
                writer.write_event(Event::Empty(el)).map_err(xml_write_err)?;
            }
            writer
                .write_event(Event::End(BytesEnd::new("Build")))
                .map_err(xml_write_err)?;
        }
    }

    // 2. <Tree activeSpec="1">
    {
        let mut tree_el = BytesStart::new("Tree");
        tree_el.push_attribute(("activeSpec", "1"));
        writer
            .write_event(Event::Start(tree_el))
            .map_err(xml_write_err)?;

        let class_id_s = class_info.integer_id.to_string();
        let ascend_id_s = ascend_info.map_or(0, |a| a.ascend_class_id).to_string();
        let ascend_internal = ascend_info.map_or("", |a| a.internal_id);
        let nodes_csv = join_u32_set(&all_nodes);
        let mastery_csv = format_mastery_effects(&spec.tree.mastery_effects);

        let mut spec_el = BytesStart::new("Spec");
        spec_el.push_attribute(("treeVersion", TREE_VERSION));
        spec_el.push_attribute(("classId", class_id_s.as_str()));
        spec_el.push_attribute(("ascendClassId", ascend_id_s.as_str()));
        spec_el.push_attribute(("classInternalId", class_id_s.as_str()));
        spec_el.push_attribute(("ascendancyInternalId", ascend_internal));
        spec_el.push_attribute(("secondaryAscendClassId", "0"));
        spec_el.push_attribute(("nodes", nodes_csv.as_str()));
        spec_el.push_attribute(("masteryEffects", mastery_csv.as_str()));
        writer
            .write_event(Event::Start(spec_el))
            .map_err(xml_write_err)?;

        for (set_num, set_nodes) in [(1u8, &ws1), (2u8, &ws2), (3u8, &ws3)] {
            if !set_nodes.is_empty() {
                let tag = format!("WeaponSet{set_num}");
                let csv = join_u32_set(set_nodes);
                let mut ws_el = BytesStart::new(tag.as_str());
                ws_el.push_attribute(("nodes", csv.as_str()));
                writer
                    .write_event(Event::Empty(ws_el))
                    .map_err(xml_write_err)?;
            }
        }

        // <Sockets>
        if resolved_jewels.is_empty() {
            writer
                .write_event(Event::Empty(BytesStart::new("Sockets")))
                .map_err(xml_write_err)?;
        } else {
            writer
                .write_event(Event::Start(BytesStart::new("Sockets")))
                .map_err(xml_write_err)?;
            for (node_id, item_id) in &resolved_jewels {
                let node_s = node_id.to_string();
                let item_s = item_id.to_string();
                let mut sock_el = BytesStart::new("Socket");
                sock_el.push_attribute(("nodeId", node_s.as_str()));
                sock_el.push_attribute(("itemId", item_s.as_str()));
                writer
                    .write_event(Event::Empty(sock_el))
                    .map_err(xml_write_err)?;
            }
            writer
                .write_event(Event::End(BytesEnd::new("Sockets")))
                .map_err(xml_write_err)?;
        }

        // <Overrides> — AttributeOverride MUST always include strNodes, dexNodes, and intNodes
        // (PassiveSpec.lua:245-259 indexes all three unconditionally).
        writer
            .write_event(Event::Start(BytesStart::new("Overrides")))
            .map_err(xml_write_err)?;
        for (&node_id, &effect_id) in &spec.tree.variants {
            let node_s = node_id.to_string();
            let effect_s = effect_id.to_string();
            let mut var_el = BytesStart::new("VariantOverride");
            var_el.push_attribute(("nodeId", node_s.as_str()));
            var_el.push_attribute(("effectId", effect_s.as_str()));
            writer
                .write_event(Event::Empty(var_el))
                .map_err(xml_write_err)?;
        }
        {
            let str_csv = join_u32_set(&str_nodes);
            let dex_csv = join_u32_set(&dex_nodes);
            let int_csv = join_u32_set(&int_nodes);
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

    // 3. <Skills activeSkillSet="1" ...>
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
            let main_active_s = group.main_active_skill.max(1).to_string();
            let group_count_s = group.group_count.map(|c| c.to_string());

            let mut skill_el = BytesStart::new("Skill");
            skill_el.push_attribute(("enabled", bool_str(group.enabled)));
            skill_el.push_attribute(("set1", bool_str(set1)));
            skill_el.push_attribute(("set2", bool_str(set2)));
            skill_el.push_attribute(("set3", bool_str(set3)));
            skill_el.push_attribute(("includeInFullDPS", bool_str(group.full_dps)));
            skill_el.push_attribute(("mainActiveSkill", main_active_s.as_str()));
            skill_el.push_attribute(("mainActiveSkillCalcs", main_active_s.as_str()));
            if let Some(label) = group.label.as_deref() {
                skill_el.push_attribute(("label", label));
            }
            if let Some(slot) = group.slot.as_deref() {
                skill_el.push_attribute(("slot", slot));
            }
            if let Some(source) = group.source.as_deref() {
                skill_el.push_attribute(("source", source));
            }
            if let Some(gc) = group_count_s.as_deref() {
                skill_el.push_attribute(("groupCount", gc));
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
                    let level_s = gem.level.max(1).to_string();
                    let quality_s = gem.quality.to_string();
                    let count_s = gem.count.unwrap_or(1).to_string();
                    let skill_part_s = gem.skill_part.map(|p| p.to_string());
                    let skill_part_calcs_s = gem.skill_part_calcs.map(|p| p.to_string());
                    let stage_s = gem.skill_stage_count.map(|c| c.to_string());
                    let stage_calcs_s = gem.skill_stage_count_calcs.map(|c| c.to_string());
                    let mine_s = gem.skill_mine_count.map(|c| c.to_string());
                    let mine_calcs_s = gem.skill_mine_count_calcs.map(|c| c.to_string());
                    let minion_item_set_s = gem.skill_minion_item_set.map(|c| c.to_string());
                    let minion_item_set_calcs_s =
                        gem.skill_minion_item_set_calcs.map(|c| c.to_string());
                    let minion_skill_s = gem.skill_minion_skill.map(|c| c.to_string());
                    let minion_skill_calcs_s = gem.skill_minion_skill_calcs.map(|c| c.to_string());
                    let corrupt_level_s = (gem.corrupt_level != 0).then(|| gem.corrupt_level.to_string());

                    let mut gem_el = BytesStart::new("Gem");
                    if !gem.id.trim().is_empty() {
                        gem_el.push_attribute(("gemId", gem.id.as_str()));
                    }
                    if let Some(skill_id) = gem.skill_id.as_deref().filter(|s| !s.trim().is_empty())
                    {
                        gem_el.push_attribute(("skillId", skill_id));
                    }
                    if let Some(name_spec) = gem.name_spec.as_deref().filter(|s| !s.is_empty()) {
                        gem_el.push_attribute(("nameSpec", name_spec));
                    }
                    if let Some(var_id) = gem.variant_id.as_deref() {
                        gem_el.push_attribute(("variantId", var_id));
                    }
                    gem_el.push_attribute(("level", level_s.as_str()));
                    gem_el.push_attribute(("quality", quality_s.as_str()));
                    gem_el.push_attribute(("enabled", bool_str(gem.enabled)));
                    if !gem.enable_global1 {
                        gem_el.push_attribute(("enableGlobal1", "false"));
                    }
                    if gem.enable_global2 {
                        gem_el.push_attribute(("enableGlobal2", "true"));
                    }
                    gem_el.push_attribute(("count", count_s.as_str()));
                    if gem.corrupted {
                        gem_el.push_attribute(("corrupted", "true"));
                    }
                    if let Some(cl) = corrupt_level_s.as_deref() {
                        gem_el.push_attribute(("corruptLevel", cl));
                    }
                    if let Some(part) = skill_part_s.as_deref() {
                        gem_el.push_attribute(("skillPart", part));
                    }
                    if let Some(part) = skill_part_calcs_s.as_deref() {
                        gem_el.push_attribute(("skillPartCalcs", part));
                    }
                    if let Some(stage) = stage_s.as_deref() {
                        gem_el.push_attribute(("skillStageCount", stage));
                    }
                    if let Some(stage) = stage_calcs_s.as_deref() {
                        gem_el.push_attribute(("skillStageCountCalcs", stage));
                    }
                    if let Some(mine) = mine_s.as_deref() {
                        gem_el.push_attribute(("skillMineCount", mine));
                    }
                    if let Some(mine) = mine_calcs_s.as_deref() {
                        gem_el.push_attribute(("skillMineCountCalcs", mine));
                    }
                    if let Some(minion) = gem.skill_minion.as_deref() {
                        gem_el.push_attribute(("skillMinion", minion));
                    }
                    if let Some(minion) = gem.skill_minion_calcs.as_deref() {
                        gem_el.push_attribute(("skillMinionCalcs", minion));
                    }
                    if let Some(set_id) = minion_item_set_s.as_deref() {
                        gem_el.push_attribute(("skillMinionItemSet", set_id));
                    }
                    if let Some(set_id) = minion_item_set_calcs_s.as_deref() {
                        gem_el.push_attribute(("skillMinionItemSetCalcs", set_id));
                    }
                    if let Some(ms) = minion_skill_s.as_deref() {
                        gem_el.push_attribute(("skillMinionSkill", ms));
                    }
                    if let Some(ms) = minion_skill_calcs_s.as_deref() {
                        gem_el.push_attribute(("skillMinionSkillCalcs", ms));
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
                    } else {
                        writer
                            .write_event(Event::Start(gem_el))
                            .map_err(xml_write_err)?;
                        for (ge, idx) in &gem.stat_set {
                            let idx_s = idx.to_string();
                            let mut el = BytesStart::new("StatSetIndex");
                            el.push_attribute(("grantedEffect", ge.as_str()));
                            el.push_attribute(("index", idx_s.as_str()));
                            writer.write_event(Event::Empty(el)).map_err(xml_write_err)?;
                        }
                        for (ge, idx) in &gem.stat_set_calcs {
                            let idx_s = idx.to_string();
                            let mut el = BytesStart::new("StatSetCalcsIndex");
                            el.push_attribute(("grantedEffect", ge.as_str()));
                            el.push_attribute(("index", idx_s.as_str()));
                            writer.write_event(Event::Empty(el)).map_err(xml_write_err)?;
                        }
                        for (ge, map) in &gem.minion_skill_stat_set_lookup {
                            let mut el = BytesStart::new("MinionSkillIndexLookup");
                            el.push_attribute(("grantedEffect", ge.as_str()));
                            writer.write_event(Event::Start(el)).map_err(xml_write_err)?;
                            for (skill_idx, stat_idx) in map {
                                let sk_s = skill_idx.to_string();
                                let st_s = stat_idx.to_string();
                                let mut map_el = BytesStart::new("MinionSkillIndexMap");
                                map_el.push_attribute(("skillIndex", sk_s.as_str()));
                                map_el.push_attribute(("statSetIndex", st_s.as_str()));
                                writer
                                    .write_event(Event::Empty(map_el))
                                    .map_err(xml_write_err)?;
                            }
                            writer
                                .write_event(Event::End(BytesEnd::new("MinionSkillIndexLookup")))
                                .map_err(xml_write_err)?;
                        }
                        for (ge, map) in &gem.minion_skill_stat_set_lookup_calcs {
                            let mut el = BytesStart::new("MinionSkillIndexLookupCalcs");
                            el.push_attribute(("grantedEffect", ge.as_str()));
                            writer.write_event(Event::Start(el)).map_err(xml_write_err)?;
                            for (skill_idx, stat_idx) in map {
                                let sk_s = skill_idx.to_string();
                                let st_s = stat_idx.to_string();
                                let mut map_el = BytesStart::new("MinionSkillIndexMap");
                                map_el.push_attribute(("skillIndex", sk_s.as_str()));
                                map_el.push_attribute(("statSetIndex", st_s.as_str()));
                                writer
                                    .write_event(Event::Empty(map_el))
                                    .map_err(xml_write_err)?;
                            }
                            writer
                                .write_event(Event::End(BytesEnd::new(
                                    "MinionSkillIndexLookupCalcs",
                                )))
                                .map_err(xml_write_err)?;
                        }
                        writer
                            .write_event(Event::End(BytesEnd::new("Gem")))
                            .map_err(xml_write_err)?;
                    }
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

    // 4. <Items activeItemSet="1" weaponSet="..." showStatDifferences="true">
    {
        let ws_s = spec.character.weapon_set.to_string();
        let mut items_el = BytesStart::new("Items");
        items_el.push_attribute(("activeItemSet", "1"));
        items_el.push_attribute(("weaponSet", ws_s.as_str()));
        items_el.push_attribute(("showStatDifferences", "true"));
        writer
            .write_event(Event::Start(items_el))
            .map_err(xml_write_err)?;

        for (idx, item) in spec.items.iter().enumerate() {
            let id_s = (idx + 1).to_string();
            let variant_s = item.variant.map(|v| v.to_string());
            let alt_strings: Vec<String> = item.variant_alts.iter().map(|v| v.to_string()).collect();

            let mut item_el = BytesStart::new("Item");
            item_el.push_attribute(("id", id_s.as_str()));
            if let Some(v) = variant_s.as_deref() {
                item_el.push_attribute(("variant", v));
            }
            const ALT_ATTRS: [&str; 5] = [
                "variantAlt",
                "variantAlt2",
                "variantAlt3",
                "variantAlt4",
                "variantAlt5",
            ];
            for (alt_idx, alt_val) in alt_strings.iter().take(ALT_ATTRS.len()).enumerate() {
                item_el.push_attribute((ALT_ATTRS[alt_idx], alt_val.as_str()));
            }
            writer
                .write_event(Event::Start(item_el))
                .map_err(xml_write_err)?;

            let normalized_raw = normalize_item_raw(&item.raw);
            let body = format!("\n{normalized_raw}\n");
            writer
                .write_event(Event::Text(BytesText::new(&body)))
                .map_err(xml_write_err)?;

            writer
                .write_event(Event::End(BytesEnd::new("Item")))
                .map_err(xml_write_err)?;
        }

        let mut item_set_el = BytesStart::new("ItemSet");
        item_set_el.push_attribute(("id", "1"));
        item_set_el.push_attribute(("title", "Default"));
        item_set_el.push_attribute(("weaponSet", ws_s.as_str()));
        writer
            .write_event(Event::Start(item_set_el))
            .map_err(xml_write_err)?;

        for (idx, item) in spec.items.iter().enumerate() {
            if let Some(slot_name) = item.slot.as_deref().filter(|s| !s.is_empty()) {
                let id_s = (idx + 1).to_string();
                let mut slot_el = BytesStart::new("Slot");
                slot_el.push_attribute(("name", slot_name));
                slot_el.push_attribute(("itemId", id_s.as_str()));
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

    // 5. <Config activeConfigSet="1">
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
            inp_el.push_attribute(("name", name.as_str()));
            match value {
                ConfigValue::Bool(b) => inp_el.push_attribute(("boolean", bool_str(*b))),
                ConfigValue::Int(i) => {
                    let s = i.to_string();
                    inp_el.push_attribute(("number", s.as_str()));
                }
                ConfigValue::Float(f) => {
                    let s = format_number_for_pob(*f);
                    inp_el.push_attribute(("number", s.as_str()));
                }
                ConfigValue::String(s) => inp_el.push_attribute(("string", s.as_str())),
            }
            writer
                .write_event(Event::Empty(inp_el))
                .map_err(xml_write_err)?;
        }

        for block in &spec.custom_modifier_blocks {
            let normalized = normalize_custom_mod_text(&block.text);
            if normalized.is_empty() {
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
            let body = format!("\n{normalized}\n");
            writer
                .write_event(Event::Text(BytesText::new(&body)))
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

fn build_effective_config(
    spec: &BuildSpec,
    milestone: &MilestoneContext,
    apply_uptime_claims: bool,
) -> Result<BTreeMap<String, ConfigValue>, BuildSpecError> {
    let mut map = BTreeMap::new();

    // 1. Explicit MilestoneContext baseline (never rely on PoB2 endgame defaults).
    map.insert(
        "resistancePenalty".to_string(),
        ConfigValue::Int(i64::from(milestone.resistance_penalty)),
    );
    map.insert(
        "enemyIsBoss".to_string(),
        ConfigValue::String(milestone.enemy_is_boss.clone()),
    );
    for (quest_key, &enabled) in &milestone.quest_rewards {
        map.insert(quest_key.clone(), ConfigValue::Bool(enabled));
    }

    // 2. Explicit spec.config overrides.
    for (k, v) in &spec.config {
        map.insert(k.clone(), v.clone());
    }

    // 3. Uptime claims (if enabled).
    if apply_uptime_claims {
        for claim in &spec.uptime_claims {
            map.insert(claim.var.clone(), claim.value.clone());
        }
    }

    // 4. Reset any act-gated choice quest rewards whose act > milestone.act to "None" (H6),
    //    so later-act quest choices never leak bonuses into earlier milestones.
    for choice_key in milestone.future_act_quest_choices() {
        map.insert(
            choice_key.to_string(),
            ConfigValue::String("None".to_string()),
        );
    }

    // 5. Reject non-finite floating-point config values (NaN / ±Inf become nil in Lua tonumber).
    for (name, value) in &map {
        if let ConfigValue::Float(f) = value
            && !f.is_finite()
        {
            return Err(BuildSpecError::NonFiniteConfigFloat {
                name: name.clone(),
                value: f.to_string(),
            });
        }
    }

    Ok(map)
}

// ---------------------------------------------------------------------------
// XML -> BuildSpec parser
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct ParsedSpecXml {
    class_id: Option<u32>,
    class_internal_id: Option<u32>,
    ascend_class_id: Option<u32>,
    ascendancy_internal_id: Option<String>,
    all_nodes: Vec<u32>,
    weapon_set_1: Vec<u32>,
    weapon_set_2: Vec<u32>,
    weapon_set_3: Vec<u32>,
    str_nodes: Vec<u32>,
    dex_nodes: Vec<u32>,
    int_nodes: Vec<u32>,
    variants: BTreeMap<u32, u32>,
    mastery_effects: BTreeMap<u32, u32>,
    sockets: Vec<(u32, u32)>,
}

#[derive(Debug)]
struct ParsedItemXml {
    id: u32,
    raw: String,
    variant: Option<u32>,
    variant_alts: Vec<u32>,
}

#[derive(Debug, Clone)]
struct ParsedSlotXml {
    name: String,
    item_id: u32,
    active: bool,
    note: Option<String>,
}

#[derive(Debug, Default)]
struct ParsedItemSetXml {
    id: u32,
    weapon_set: Option<u8>,
    slots: Vec<ParsedSlotXml>,
    runes: BTreeMap<String, String>,
}

#[derive(Debug, Default)]
struct ParsedSkillSetXml {
    id: u32,
    skills: Vec<SkillGroup>,
}

#[derive(Debug, Default)]
struct ParsedConfigSetXml {
    id: u32,
    inputs: BTreeMap<String, ConfigValue>,
    custom_modifier_blocks: Vec<CustomModifierBlock>,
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

    let mut stack: Vec<Section> = Vec::new();
    let mut saw_root = false;

    // <Build>
    let mut build_level: u8 = 1;
    let mut build_class_name: Option<String> = None;
    let mut build_ascend_name: Option<String> = None;
    let mut build_main_socket_group: u32 = 1;
    let mut spectres: Vec<String> = Vec::new();
    let mut beast_companions: Vec<String> = Vec::new();

    // <Tree>
    let mut active_spec_idx: usize = 1;
    let mut specs: Vec<ParsedSpecXml> = Vec::new();
    let mut cur_spec: Option<ParsedSpecXml> = None;

    // <Skills>
    let mut active_skill_set_id: u32 = 1;
    let mut skill_sets: Vec<ParsedSkillSetXml> = Vec::new();
    let mut legacy_skills: Vec<SkillGroup> = Vec::new();
    let mut cur_skill_set: Option<ParsedSkillSetXml> = None;
    let mut cur_skill: Option<SkillGroup> = None;
    let mut cur_skill_removed = false;
    let mut cur_gem: Option<GemSpec> = None;
    let mut cur_minion_lookup_ge: Option<String> = None;

    // <Items>
    let mut active_item_set_id: u32 = 1;
    let mut items_weapon_set: Option<u8> = None;
    let mut parsed_items: Vec<ParsedItemXml> = Vec::new();
    let mut cur_item: Option<ParsedItemXml> = None;
    let mut cur_item_text = String::new();
    let mut item_sets: Vec<ParsedItemSetXml> = Vec::new();
    let mut legacy_slots: Vec<ParsedSlotXml> = Vec::new();
    let mut cur_item_set: Option<ParsedItemSetXml> = None;

    // <Config>
    let mut active_config_set_id: u32 = 1;
    let mut config_sets: Vec<ParsedConfigSetXml> = Vec::new();
    let mut legacy_inputs: BTreeMap<String, ConfigValue> = BTreeMap::new();
    let mut legacy_custom_mod_blocks: Vec<CustomModifierBlock> = Vec::new();
    let mut cur_config_set: Option<ParsedConfigSetXml> = None;
    let mut cur_custom_mod: Option<(String, bool)> = None;
    let mut cur_custom_mod_text = String::new();

    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let name_bytes = e.name();
                let tag = std::str::from_utf8(name_bytes.as_ref()).map_err(|err| {
                    BuildSpecError::XmlParse(format!("invalid UTF-8 tag name: {err}"))
                })?;
                let attrs = collect_attrs(e, &reader)?;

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
                            &attrs,
                            &mut build_level,
                            &mut build_class_name,
                            &mut build_ascend_name,
                            &mut build_main_socket_group,
                        );
                        Section::Build
                    }
                    (Some(Section::Build), "Spectre") => {
                        if let Some(id) = attrs.get("id").filter(|s| !s.is_empty()) {
                            spectres.push(id.clone());
                        }
                        Section::Ignored
                    }
                    (Some(Section::Build), "BeastCompanion") => {
                        if let Some(id) = attrs.get("id").filter(|s| !s.is_empty()) {
                            beast_companions.push(id.clone());
                        }
                        Section::Ignored
                    }
                    (Some(Section::Root), "Tree") => {
                        if let Some(v) = attrs.get("activeSpec").and_then(|s| s.parse().ok()) {
                            active_spec_idx = v;
                        }
                        Section::Tree
                    }
                    (Some(Section::Tree), "Spec") | (Some(Section::Root), "Spec") => {
                        cur_spec = Some(parse_spec_attrs(&attrs));
                        Section::Spec
                    }
                    (Some(Section::Spec), "Sockets") => Section::SpecSockets,
                    (Some(Section::Spec), "Overrides") => Section::SpecOverrides,
                    (Some(Section::Spec), tag) if tag.starts_with("WeaponSet") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_weapon_set_tag(tag, &attrs, spec);
                        }
                        Section::Ignored
                    }
                    (Some(Section::SpecSockets), "Socket") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_socket_attrs(&attrs, spec);
                        }
                        Section::Ignored
                    }
                    (Some(Section::SpecOverrides), "AttributeOverride") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_attribute_override_attrs(&attrs, spec);
                        }
                        Section::Ignored
                    }
                    (Some(Section::SpecOverrides), "VariantOverride") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_variant_override_attrs(&attrs, spec);
                        }
                        Section::Ignored
                    }
                    (Some(Section::Root), "Skills") => {
                        if let Some(v) = attrs.get("activeSkillSet").and_then(|s| s.parse().ok()) {
                            active_skill_set_id = v;
                        }
                        Section::Skills
                    }
                    (Some(Section::Skills), "SkillSet") => {
                        let id = attrs
                            .get("id")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(1);
                        cur_skill_set = Some(ParsedSkillSetXml {
                            id,
                            skills: Vec::new(),
                        });
                        Section::SkillSet
                    }
                    (Some(Section::Skills), "Skill") | (Some(Section::SkillSet), "Skill") => {
                        cur_skill_removed = attrs.get("removed").is_some_and(|v| v == "true");
                        cur_skill = Some(parse_skill_attrs(&attrs));
                        Section::Skill
                    }
                    (Some(Section::Skill), "Gem") => {
                        cur_gem = Some(parse_gem_attrs(&attrs));
                        Section::Gem
                    }
                    (Some(Section::Gem), "StatSetIndex") => {
                        if let Some(gem) = cur_gem.as_mut() {
                            apply_stat_set_attrs(&attrs, &mut gem.stat_set);
                        }
                        Section::Ignored
                    }
                    (Some(Section::Gem), "StatSetCalcsIndex") => {
                        if let Some(gem) = cur_gem.as_mut() {
                            apply_stat_set_attrs(&attrs, &mut gem.stat_set_calcs);
                        }
                        Section::Ignored
                    }
                    (Some(Section::Gem), "MinionSkillIndexLookup") => {
                        cur_minion_lookup_ge =
                            attrs.get("grantedEffect").filter(|s| !s.is_empty()).cloned();
                        Section::MinionSkillIndexLookup
                    }
                    (Some(Section::Gem), "MinionSkillIndexLookupCalcs") => {
                        cur_minion_lookup_ge =
                            attrs.get("grantedEffect").filter(|s| !s.is_empty()).cloned();
                        Section::MinionSkillIndexLookupCalcs
                    }
                    (Some(Section::MinionSkillIndexLookup), "MinionSkillIndexMap") => {
                        if let (Some(gem), Some(ge)) =
                            (cur_gem.as_mut(), cur_minion_lookup_ge.as_deref())
                        {
                            apply_minion_skill_map_attrs(
                                &attrs,
                                ge,
                                &mut gem.minion_skill_stat_set_lookup,
                            );
                        }
                        Section::Ignored
                    }
                    (Some(Section::MinionSkillIndexLookupCalcs), "MinionSkillIndexMap") => {
                        if let (Some(gem), Some(ge)) =
                            (cur_gem.as_mut(), cur_minion_lookup_ge.as_deref())
                        {
                            apply_minion_skill_map_attrs(
                                &attrs,
                                ge,
                                &mut gem.minion_skill_stat_set_lookup_calcs,
                            );
                        }
                        Section::Ignored
                    }
                    (Some(Section::Root), "Items") => {
                        if let Some(v) = attrs.get("activeItemSet").and_then(|s| s.parse().ok()) {
                            active_item_set_id = v;
                        }
                        items_weapon_set = parse_weapon_set_attr(&attrs);
                        Section::Items
                    }
                    (Some(Section::Items), "Item") => {
                        let item = parse_item_attrs(&attrs);
                        cur_item = Some(item);
                        cur_item_text.clear();
                        Section::Item
                    }
                    (Some(Section::Items), "ItemSet") => {
                        let id = attrs
                            .get("id")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(1);
                        cur_item_set = Some(ParsedItemSetXml {
                            id,
                            weapon_set: parse_weapon_set_attr(&attrs),
                            slots: Vec::new(),
                            runes: BTreeMap::new(),
                        });
                        Section::ItemSet
                    }
                    (Some(Section::Items), "Slot") => {
                        if let Some(slot) = parse_slot_attrs(&attrs) {
                            legacy_slots.push(slot);
                        }
                        Section::Ignored
                    }
                    (Some(Section::ItemSet), "Slot") => {
                        if let (Some(set), Some(slot)) =
                            (cur_item_set.as_mut(), parse_slot_attrs(&attrs))
                        {
                            set.slots.push(slot);
                        }
                        Section::Ignored
                    }
                    (Some(Section::ItemSet), "RuneSlot") => {
                        if let Some(set) = cur_item_set.as_mut() {
                            apply_rune_slot_attrs(&attrs, &mut set.runes);
                        }
                        Section::Ignored
                    }
                    (Some(Section::Root), "Config") => {
                        if let Some(v) = attrs.get("activeConfigSet").and_then(|s| s.parse().ok()) {
                            active_config_set_id = v;
                        }
                        Section::Config
                    }
                    (Some(Section::Config), "ConfigSet") => {
                        let id = attrs
                            .get("id")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(1);
                        cur_config_set = Some(ParsedConfigSetXml {
                            id,
                            inputs: BTreeMap::new(),
                            custom_modifier_blocks: Vec::new(),
                        });
                        Section::ConfigSet
                    }
                    (Some(Section::Config), "Input") => {
                        apply_config_input_attrs(&attrs, &mut legacy_inputs)?;
                        Section::Ignored
                    }
                    (Some(Section::ConfigSet), "Input") => {
                        if let Some(set) = cur_config_set.as_mut() {
                            apply_config_input_attrs(&attrs, &mut set.inputs)?;
                        }
                        Section::Ignored
                    }
                    (Some(Section::Config), "CustomModifierBlock")
                    | (Some(Section::ConfigSet), "CustomModifierBlock") => {
                        let title = attrs
                            .get("title")
                            .filter(|s| !s.is_empty())
                            .cloned()
                            .unwrap_or_else(|| "Default".to_string());
                        let enabled = attrs.get("enabled").is_none_or(|v| v == "true");
                        cur_custom_mod = Some((title, enabled));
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
                let attrs = collect_attrs(e, &reader)?;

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
                            &attrs,
                            &mut build_level,
                            &mut build_class_name,
                            &mut build_ascend_name,
                            &mut build_main_socket_group,
                        );
                    }
                    (Some(Section::Build), "Spectre") => {
                        if let Some(id) = attrs.get("id").filter(|s| !s.is_empty()) {
                            spectres.push(id.clone());
                        }
                    }
                    (Some(Section::Build), "BeastCompanion") => {
                        if let Some(id) = attrs.get("id").filter(|s| !s.is_empty()) {
                            beast_companions.push(id.clone());
                        }
                    }
                    (Some(Section::Tree), "Spec") | (Some(Section::Root), "Spec") => {
                        specs.push(parse_spec_attrs(&attrs));
                    }
                    (Some(Section::Spec), tag) if tag.starts_with("WeaponSet") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_weapon_set_tag(tag, &attrs, spec);
                        }
                    }
                    (Some(Section::SpecSockets), "Socket") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_socket_attrs(&attrs, spec);
                        }
                    }
                    (Some(Section::SpecOverrides), "AttributeOverride") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_attribute_override_attrs(&attrs, spec);
                        }
                    }
                    (Some(Section::SpecOverrides), "VariantOverride") => {
                        if let Some(spec) = cur_spec.as_mut() {
                            apply_variant_override_attrs(&attrs, spec);
                        }
                    }
                    (Some(Section::Skills), "Skill") => {
                        if !attrs.get("removed").is_some_and(|v| v == "true") {
                            legacy_skills.push(parse_skill_attrs(&attrs));
                        }
                    }
                    (Some(Section::SkillSet), "Skill") => {
                        if !attrs.get("removed").is_some_and(|v| v == "true")
                            && let Some(set) = cur_skill_set.as_mut()
                        {
                            set.skills.push(parse_skill_attrs(&attrs));
                        }
                    }
                    (Some(Section::Skill), "Gem") => {
                        if let Some(skill) = cur_skill.as_mut() {
                            skill.gems.push(parse_gem_attrs(&attrs));
                        }
                    }
                    (Some(Section::Gem), "StatSetIndex") => {
                        if let Some(gem) = cur_gem.as_mut() {
                            apply_stat_set_attrs(&attrs, &mut gem.stat_set);
                        }
                    }
                    (Some(Section::Gem), "StatSetCalcsIndex") => {
                        if let Some(gem) = cur_gem.as_mut() {
                            apply_stat_set_attrs(&attrs, &mut gem.stat_set_calcs);
                        }
                    }
                    (Some(Section::MinionSkillIndexLookup), "MinionSkillIndexMap") => {
                        if let (Some(gem), Some(ge)) =
                            (cur_gem.as_mut(), cur_minion_lookup_ge.as_deref())
                        {
                            apply_minion_skill_map_attrs(
                                &attrs,
                                ge,
                                &mut gem.minion_skill_stat_set_lookup,
                            );
                        }
                    }
                    (Some(Section::MinionSkillIndexLookupCalcs), "MinionSkillIndexMap") => {
                        if let (Some(gem), Some(ge)) =
                            (cur_gem.as_mut(), cur_minion_lookup_ge.as_deref())
                        {
                            apply_minion_skill_map_attrs(
                                &attrs,
                                ge,
                                &mut gem.minion_skill_stat_set_lookup_calcs,
                            );
                        }
                    }
                    (Some(Section::Items), "Slot") => {
                        if let Some(slot) = parse_slot_attrs(&attrs) {
                            legacy_slots.push(slot);
                        }
                    }
                    (Some(Section::ItemSet), "Slot") => {
                        if let (Some(set), Some(slot)) =
                            (cur_item_set.as_mut(), parse_slot_attrs(&attrs))
                        {
                            set.slots.push(slot);
                        }
                    }
                    (Some(Section::ItemSet), "RuneSlot") => {
                        if let Some(set) = cur_item_set.as_mut() {
                            apply_rune_slot_attrs(&attrs, &mut set.runes);
                        }
                    }
                    (Some(Section::Config), "Input") => {
                        apply_config_input_attrs(&attrs, &mut legacy_inputs)?;
                    }
                    (Some(Section::ConfigSet), "Input") => {
                        if let Some(set) = cur_config_set.as_mut() {
                            apply_config_input_attrs(&attrs, &mut set.inputs)?;
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(ref e)) => {
                match stack.last().copied() {
                    Some(Section::Item) => {
                        let text = e.unescape().map_err(|err| {
                            BuildSpecError::XmlParse(format!(
                                "failed to unescape item text: {err}"
                            ))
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
                }
            }
            Ok(Event::CData(ref e)) => {
                match stack.last().copied() {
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
                }
            }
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
                                item.raw = normalize_item_raw(&cur_item_text);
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
                                let normalized = normalize_custom_mod_text(&cur_custom_mod_text);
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

    // Select active spec.
    let active_spec = if specs.is_empty() {
        ParsedSpecXml::default()
    } else {
        let idx = active_spec_idx.saturating_sub(1).min(specs.len() - 1);
        specs.swap_remove(idx)
    };

    // Resolve class & ascendancy.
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

    // Partition passives into weapon sets 0/1/2/3 and strip implied class/ascendancy start nodes.
    let ws1_set: BTreeSet<u32> = active_spec.weapon_set_1.into_iter().collect();
    let ws2_set: BTreeSet<u32> = active_spec.weapon_set_2.into_iter().collect();
    let ws3_set: BTreeSet<u32> = active_spec.weapon_set_3.into_iter().collect();

    let class_start = class_info.map(|c| c.start_node_id);
    let ascend_start = ascend_info.map(|a| a.start_node_id);

    let ws0_set: BTreeSet<u32> = active_spec
        .all_nodes
        .into_iter()
        .filter(|id| {
            !ws1_set.contains(id)
                && !ws2_set.contains(id)
                && !ws3_set.contains(id)
                && Some(*id) != class_start
                && Some(*id) != ascend_start
        })
        .collect();

    // Select active skill set and filter unmodified engine-generated source groups
    // (mirrors PoB2's `cacheGrantedSkillGroupState` predicate in `Modules/CalcSetup.lua:820-825`).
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

    // Select active item set and resolve slots / jewels / runes.
    let active_item_set = if let Some(pos) =
        item_sets.iter().position(|s| s.id == active_item_set_id)
    {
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

    // Build items list with deterministic keys `item-{id}` and attach slot metadata.
    let mut id_to_key: HashMap<u32, String> = HashMap::with_capacity(parsed_items.len());
    let mut id_to_index: HashMap<u32, usize> = HashMap::with_capacity(parsed_items.len());
    let mut items: Vec<ItemSpec> = Vec::with_capacity(parsed_items.len());

    for item in parsed_items {
        let key = format!("item-{}", item.id);
        let idx = items.len();
        id_to_key.insert(item.id, key.clone());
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

    // Remap `source="Item:<old_id>:<name>"` to the 1-based item index `buildspec_to_xml` will emit,
    // so sparse item IDs from desktop PoB2 XMLs stay matched by `CalcSetup.lua:1950`.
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
                // Rare case: same Item id referenced by two distinct slots.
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
            && let Some(key) = id_to_key.get(&item_id)
        {
            jewels.insert(node_id, key.clone());
        }
    }

    // Select active config set.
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

    let str_sorted: Vec<u32> = active_spec
        .str_nodes
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let dex_sorted: Vec<u32> = active_spec
        .dex_nodes
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let int_sorted: Vec<u32> = active_spec
        .int_nodes
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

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
            nodes: ws0_set.into_iter().collect(),
            weapon_set_1: ws1_set.into_iter().collect(),
            weapon_set_2: ws2_set.into_iter().collect(),
            weapon_set_3: ws3_set.into_iter().collect(),
            attributes: AttributeOverrides {
                str: str_sorted,
                dex: dex_sorted,
                int: int_sorted,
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

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn xml_write_err(err: std::io::Error) -> BuildSpecError {
    BuildSpecError::XmlWrite(err.to_string())
}

fn bool_str(b: bool) -> &'static str {
    if b { "true" } else { "false" }
}

fn join_u32_set(set: &BTreeSet<u32>) -> String {
    let mut out = String::new();
    for (idx, id) in set.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&id.to_string());
    }
    out
}

fn format_mastery_effects(map: &BTreeMap<u32, u32>) -> String {
    let mut out = String::new();
    for (idx, (mastery, effect)) in map.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&format!("{{{mastery},{effect}}}"));
    }
    out
}

fn format_number_for_pob(f: f64) -> String {
    if f.is_finite() && f.fract() == 0.0 && f >= (i64::MIN as f64) && f <= (i64::MAX as f64) {
        (f as i64).to_string()
    } else {
        f.to_string()
    }
}

fn normalize_item_raw(raw: &str) -> String {
    raw.replace("\r\n", "\n")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn normalize_custom_mod_text(raw: &str) -> String {
    raw.replace("\r\n", "\n").trim().to_string()
}

fn check_disjoint_sets(sets: &[(&BTreeSet<u32>, u8)]) -> Result<(), BuildSpecError> {
    for i in 0..sets.len() {
        for j in (i + 1)..sets.len() {
            if let Some(&node_id) = sets[i].0.intersection(sets[j].0).next() {
                return Err(BuildSpecError::ConflictingNodeWeaponSet {
                    node_id,
                    set_a: sets[i].1,
                    set_b: sets[j].1,
                });
            }
        }
    }
    Ok(())
}

fn check_disjoint_attributes(
    str_nodes: &BTreeSet<u32>,
    dex_nodes: &BTreeSet<u32>,
    int_nodes: &BTreeSet<u32>,
) -> Result<(), BuildSpecError> {
    for (a, a_name, b, b_name) in [
        (str_nodes, "str", dex_nodes, "dex"),
        (str_nodes, "str", int_nodes, "int"),
        (dex_nodes, "dex", int_nodes, "int"),
    ] {
        if let Some(&node_id) = a.intersection(b).next() {
            return Err(BuildSpecError::ConflictingAttributeOverride {
                node_id,
                attr_a: a_name,
                attr_b: b_name,
            });
        }
    }
    Ok(())
}

fn collect_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
) -> Result<HashMap<String, String>, BuildSpecError> {
    let mut map = HashMap::new();
    for attr in e.attributes() {
        let attr = attr.map_err(|err| BuildSpecError::XmlParse(err.to_string()))?;
        let key = std::str::from_utf8(attr.key.as_ref())
            .map_err(|err| BuildSpecError::XmlParse(format!("invalid UTF-8 attr key: {err}")))?
            .to_string();
        let val = attr
            .decode_and_unescape_value(reader.decoder())
            .map_err(|err| BuildSpecError::XmlParse(format!("invalid attr `{key}` value: {err}")))?
            .into_owned();
        map.insert(key, val);
    }
    Ok(map)
}

fn parse_u32_csv(csv: &str) -> Vec<u32> {
    csv.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u32>().ok())
        .collect()
}

fn parse_mastery_effects(raw: &str) -> BTreeMap<u32, u32> {
    let mut map = BTreeMap::new();
    let mut rest = raw;
    while let Some(open) = rest.find('{') {
        rest = &rest[open + 1..];
        let Some(close) = rest.find('}') else {
            break;
        };
        let pair = &rest[..close];
        if let Some((a, b)) = pair.split_once(',')
            && let (Ok(m), Ok(e)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>())
        {
            map.insert(m, e);
        }
        rest = &rest[close + 1..];
    }
    map
}

fn apply_build_attrs(
    attrs: &HashMap<String, String>,
    level: &mut u8,
    class_name: &mut Option<String>,
    ascend_name: &mut Option<String>,
    main_socket_group: &mut u32,
) {
    if let Some(v) = attrs.get("level").and_then(|s| s.parse::<u8>().ok()) {
        *level = v;
    }
    if let Some(v) = attrs.get("className").filter(|s| !s.is_empty()) {
        *class_name = Some(v.clone());
    }
    if let Some(v) = attrs.get("ascendClassName") {
        *ascend_name = Some(v.clone());
    }
    if let Some(v) = attrs
        .get("mainSkillIndex")
        .or_else(|| attrs.get("mainSocketGroup"))
        .and_then(|s| s.parse::<u32>().ok())
    {
        *main_socket_group = v;
    }
}

fn parse_spec_attrs(attrs: &HashMap<String, String>) -> ParsedSpecXml {
    ParsedSpecXml {
        class_id: attrs.get("classId").and_then(|s| s.parse().ok()),
        class_internal_id: attrs.get("classInternalId").and_then(|s| s.parse().ok()),
        ascend_class_id: attrs.get("ascendClassId").and_then(|s| s.parse().ok()),
        ascendancy_internal_id: attrs.get("ascendancyInternalId").cloned(),
        all_nodes: attrs
            .get("nodes")
            .map(|s| parse_u32_csv(s))
            .unwrap_or_default(),
        mastery_effects: attrs
            .get("masteryEffects")
            .map(|s| parse_mastery_effects(s))
            .unwrap_or_default(),
        ..Default::default()
    }
}

fn apply_weapon_set_tag(tag: &str, attrs: &HashMap<String, String>, spec: &mut ParsedSpecXml) {
    let Some(nodes_str) = attrs.get("nodes") else {
        return;
    };
    let parsed = parse_u32_csv(nodes_str);
    match tag {
        "WeaponSet1" => spec.weapon_set_1.extend(parsed),
        "WeaponSet2" => spec.weapon_set_2.extend(parsed),
        "WeaponSet3" => spec.weapon_set_3.extend(parsed),
        _ => {}
    }
}

fn apply_socket_attrs(attrs: &HashMap<String, String>, spec: &mut ParsedSpecXml) {
    if let (Some(node_id), Some(item_id)) = (
        attrs.get("nodeId").and_then(|s| s.parse::<u32>().ok()),
        attrs.get("itemId").and_then(|s| s.parse::<u32>().ok()),
    ) {
        spec.sockets.push((node_id, item_id));
    }
}

fn apply_attribute_override_attrs(attrs: &HashMap<String, String>, spec: &mut ParsedSpecXml) {
    if let Some(s) = attrs.get("strNodes") {
        spec.str_nodes.extend(parse_u32_csv(s));
    }
    if let Some(s) = attrs.get("dexNodes") {
        spec.dex_nodes.extend(parse_u32_csv(s));
    }
    if let Some(s) = attrs.get("intNodes") {
        spec.int_nodes.extend(parse_u32_csv(s));
    }
}

fn apply_variant_override_attrs(attrs: &HashMap<String, String>, spec: &mut ParsedSpecXml) {
    if let (Some(node_id), Some(effect_id)) = (
        attrs.get("nodeId").and_then(|s| s.parse::<u32>().ok()),
        attrs.get("effectId").and_then(|s| s.parse::<u32>().ok()),
    ) {
        spec.variants.insert(node_id, effect_id);
    }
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
        && group.gems.first().is_none_or(|g| !gem_has_user_overrides(g))
        && group.label.is_none()
        && group.enabled
        && !group.full_dps
        && group.group_count.is_none_or(|c| c == 1)
        && group.main_active_skill == 1
        && group.sets.as_slice() == expected_sets
}

fn parse_skill_attrs(attrs: &HashMap<String, String>) -> SkillGroup {
    // Matches SkillsTab.lua:307-324 & ProcessSocketGroup:1408-1416
    let enabled = attrs.get("active").is_some_and(|v| v == "true")
        || attrs.get("enabled").is_some_and(|v| v == "true");
    let full_dps = attrs
        .get("includeInFullDPS")
        .is_some_and(|v| v == "true");

    let set1 = attrs.get("set1").is_none_or(|v| v == "true");
    let set2 = attrs.get("set2").is_none_or(|v| v == "true");
    let set3 = match attrs.get("set3") {
        Some(v) => v == "true",
        None => set1 && set2,
    };

    let mut sets = Vec::new();
    if set1 {
        sets.push(1);
    }
    if set2 {
        sets.push(2);
    }
    if set3 {
        sets.push(3);
    }
    if sets.is_empty() {
        sets = vec![1, 2, 3];
    }

    SkillGroup {
        role: String::new(),
        enabled,
        sets,
        full_dps,
        label: attrs.get("label").filter(|s| !s.is_empty()).cloned(),
        slot: attrs.get("slot").filter(|s| !s.is_empty()).cloned(),
        source: attrs.get("source").filter(|s| !s.is_empty()).cloned(),
        group_count: attrs.get("groupCount").and_then(|s| s.parse().ok()),
        main_active_skill: attrs
            .get("mainActiveSkill")
            .and_then(|s| s.parse().ok())
            .unwrap_or(1),
        gems: Vec::new(),
    }
}

fn parse_gem_attrs(attrs: &HashMap<String, String>) -> GemSpec {
    let gem_id = attrs
        .get("gemId")
        .filter(|s| !s.is_empty() && *s != "nil")
        .cloned();
    let raw_skill_id = attrs
        .get("skillId")
        .filter(|s| !s.is_empty() && *s != "nil")
        .cloned();

    // Preserve PoB2's `if gemId ... elseif skillId` distinction (SkillsTab.lua:329-359):
    // normal gems carry `gemId` (and derive `skillId` in PoB2), whereas item-, tree-, or
    // Default-Attack-granted skills without `gemId` must round-trip via `skill_id` alone
    // without emitting `gemId`.
    let (id, skill_id) = match gem_id {
        Some(gid) => (gid, None),
        None => (String::new(), raw_skill_id),
    };

    let name_spec = attrs
        .get("nameSpec")
        .filter(|s| s.starts_with("Spectre:") || s.starts_with("Companion:"))
        .cloned();

    let level = attrs
        .get("level")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(1);
    let quality = attrs
        .get("quality")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let enabled = attrs.get("enabled").is_none_or(|v| v == "true");
    let enable_global1 = attrs.get("enableGlobal1").is_none_or(|v| v == "true");
    let enable_global2 = attrs.get("enableGlobal2").is_some_and(|v| v == "true");
    let count = attrs
        .get("count")
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&c| c != 1);
    let corrupted = attrs.get("corrupted").is_some_and(|v| v == "true");
    let corrupt_level = attrs
        .get("corruptLevel")
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0);

    GemSpec {
        id,
        skill_id,
        name_spec,
        level,
        quality,
        enabled,
        enable_global1,
        enable_global2,
        variant_id: attrs
            .get("variantId")
            .filter(|s| !s.is_empty() && *s != "nil")
            .cloned(),
        count,
        skill_part: attrs.get("skillPart").and_then(|s| s.parse().ok()),
        skill_part_calcs: attrs.get("skillPartCalcs").and_then(|s| s.parse().ok()),
        skill_stage_count: attrs.get("skillStageCount").and_then(|s| s.parse().ok()),
        skill_stage_count_calcs: attrs
            .get("skillStageCountCalcs")
            .and_then(|s| s.parse().ok()),
        skill_mine_count: attrs.get("skillMineCount").and_then(|s| s.parse().ok()),
        skill_mine_count_calcs: attrs
            .get("skillMineCountCalcs")
            .and_then(|s| s.parse().ok()),
        skill_minion: attrs
            .get("skillMinion")
            .filter(|s| !s.is_empty() && *s != "nil")
            .cloned(),
        skill_minion_calcs: attrs
            .get("skillMinionCalcs")
            .filter(|s| !s.is_empty() && *s != "nil")
            .cloned(),
        skill_minion_item_set: attrs
            .get("skillMinionItemSet")
            .and_then(|s| s.parse().ok()),
        skill_minion_item_set_calcs: attrs
            .get("skillMinionItemSetCalcs")
            .and_then(|s| s.parse().ok()),
        skill_minion_skill: attrs.get("skillMinionSkill").and_then(|s| s.parse().ok()),
        skill_minion_skill_calcs: attrs
            .get("skillMinionSkillCalcs")
            .and_then(|s| s.parse().ok()),
        corrupted,
        corrupt_level,
        stat_set: BTreeMap::new(),
        stat_set_calcs: BTreeMap::new(),
        minion_skill_stat_set_lookup: BTreeMap::new(),
        minion_skill_stat_set_lookup_calcs: BTreeMap::new(),
        note: attrs.get("note").filter(|s| !s.is_empty()).cloned(),
    }
}

fn apply_stat_set_attrs(attrs: &HashMap<String, String>, out: &mut BTreeMap<String, u32>) {
    if let (Some(ge), Some(idx)) = (
        attrs.get("grantedEffect").filter(|s| !s.is_empty()),
        attrs.get("index").and_then(|s| s.parse::<u32>().ok()),
    ) {
        out.insert(ge.clone(), idx);
    }
}

fn apply_minion_skill_map_attrs(
    attrs: &HashMap<String, String>,
    granted_effect: &str,
    out: &mut BTreeMap<String, BTreeMap<u32, u32>>,
) {
    if let (Some(skill_idx), Some(stat_idx)) = (
        attrs.get("skillIndex").and_then(|s| s.parse::<u32>().ok()),
        attrs.get("statSetIndex").and_then(|s| s.parse::<u32>().ok()),
    ) {
        out.entry(granted_effect.to_string())
            .or_default()
            .insert(skill_idx, stat_idx);
    }
}

fn parse_item_attrs(attrs: &HashMap<String, String>) -> ParsedItemXml {
    let id = attrs.get("id").and_then(|s| s.parse().ok()).unwrap_or(0);
    let variant = attrs.get("variant").and_then(|s| s.parse().ok());
    let mut variant_alts = Vec::new();
    for key in [
        "variantAlt",
        "variantAlt2",
        "variantAlt3",
        "variantAlt4",
        "variantAlt5",
    ] {
        if let Some(v) = attrs.get(key).and_then(|s| s.parse().ok()) {
            variant_alts.push(v);
        }
    }
    ParsedItemXml {
        id,
        raw: String::new(),
        variant,
        variant_alts,
    }
}

fn parse_weapon_set_attr(attrs: &HashMap<String, String>) -> Option<u8> {
    if let Some(ws) = attrs.get("weaponSet").and_then(|s| s.parse::<u8>().ok()) {
        return Some(ws);
    }
    if attrs
        .get("useSecondWeaponSet")
        .is_some_and(|v| v == "true")
    {
        return Some(2);
    }
    None
}

fn parse_slot_attrs(attrs: &HashMap<String, String>) -> Option<ParsedSlotXml> {
    let name = attrs.get("name")?.clone();
    let item_id = attrs.get("itemId")?.parse::<u32>().ok()?;
    let active = attrs.get("active").is_some_and(|v| v == "true");
    let note = attrs.get("note").filter(|s| !s.is_empty()).cloned();
    Some(ParsedSlotXml {
        name,
        item_id,
        active,
        note,
    })
}

fn apply_rune_slot_attrs(attrs: &HashMap<String, String>, runes: &mut BTreeMap<String, String>) {
    if let (Some(slot), Some(rune)) = (attrs.get("slotName"), attrs.get("runeName"))
        && !slot.is_empty()
        && !rune.is_empty()
        && rune != "None"
    {
        runes.insert(slot.clone(), rune.clone());
    }
}

fn apply_config_input_attrs(
    attrs: &HashMap<String, String>,
    inputs: &mut BTreeMap<String, ConfigValue>,
) -> Result<(), BuildSpecError> {
    let name = attrs.get("name").ok_or_else(|| {
        BuildSpecError::InvalidXml("<Input> element missing 'name' attribute".to_string())
    })?;
    if let Some(num_str) = attrs.get("number") {
        let val = if let Ok(i) = num_str.trim().parse::<i64>() {
            ConfigValue::Int(i)
        } else {
            let f = num_str.trim().parse::<f64>().map_err(|_| {
                BuildSpecError::InvalidXml(format!(
                    "invalid number attribute '{num_str}' on <Input name=\"{name}\">"
                ))
            })?;
            if !f.is_finite() {
                return Err(BuildSpecError::InvalidXml(format!(
                    "non-finite number attribute '{num_str}' on <Input name=\"{name}\">"
                )));
            }
            ConfigValue::Float(f)
        };
        inputs.insert(name.clone(), val);
    } else if let Some(bool_str) = attrs.get("boolean") {
        inputs.insert(name.clone(), ConfigValue::Bool(bool_str == "true"));
    } else if let Some(str_val) = attrs.get("string") {
        inputs.insert(name.clone(), ConfigValue::String(str_val.clone()));
    } else {
        return Err(BuildSpecError::InvalidXml(format!(
            "<Input name=\"{name}\"> missing number, boolean, or string attribute"
        )));
    }
    Ok(())
}
