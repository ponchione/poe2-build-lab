use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;

use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer};

use super::BuildSpecError;
use super::milestones::MilestoneContext;
use super::schema::{
    AttributeOverrides, BuildSpec, CharacterSpec, ConfigValue, CustomModifierBlock, GemSpec,
    ItemSpec, MetaSpec, ObjectiveSpec, SkillGroup, StarterGearSpec, TreeSpec, lookup_ascendancy,
    lookup_ascendancy_by_legacy_id, lookup_ascendancy_by_name, lookup_class, lookup_class_by_id,
};
use super::xml_attrs::{
    Attrs, ParsedConfigSetXml, ParsedItemSetXml, ParsedSlotXml, ParsedSpecXml, VARIANT_ALT_ATTRS,
    parse_config_input, parse_item, parse_weapon_set,
};
use super::xml_fmt::{
    check_disjoint_attributes, check_disjoint_sets, format_mastery_effects, format_number_for_pob,
    join_ids, normalize_custom_mod_text, normalize_item_raw, sorted_dedup,
};
use super::xml_skills::{filter_generated_skills_remapping_main, parse_gem, parse_skill};

const TARGET_VERSION: &str = "0_1";
const TREE_VERSION: &str = "1_0";

/// A start tag being built. Numbers and booleans are written in their `Display` form.
struct Element(BytesStart<'static>);

impl Element {
    fn new(tag: &'static str) -> Self {
        Self(BytesStart::new(tag))
    }

    fn attr(mut self, key: &str, value: impl Display) -> Self {
        self.0.push_attribute((key, value.to_string().as_str()));
        self
    }

    fn attr_opt(self, key: &str, value: Option<impl Display>) -> Self {
        match value {
            Some(v) => self.attr(key, v),
            None => self,
        }
    }
}

struct XmlOut(Writer<Vec<u8>>);

impl XmlOut {
    fn new() -> Self {
        Self(Writer::new_with_indent(
            Vec::with_capacity(16 * 1024),
            b'\t',
            1,
        ))
    }

    fn write(&mut self, ev: Event<'_>) -> Result<(), BuildSpecError> {
        self.0
            .write_event(ev)
            .map_err(|e| BuildSpecError::XmlWrite(e.to_string()))
    }

    fn start(&mut self, el: Element) -> Result<(), BuildSpecError> {
        self.write(Event::Start(el.0))
    }

    fn empty(&mut self, el: Element) -> Result<(), BuildSpecError> {
        self.write(Event::Empty(el.0))
    }

    fn end(&mut self, tag: &str) -> Result<(), BuildSpecError> {
        self.write(Event::End(BytesEnd::new(tag)))
    }

    /// Writes `el` around `children`, or as an empty element when there are none.
    fn list(
        &mut self,
        el: Element,
        children: impl IntoIterator<Item = Element>,
    ) -> Result<(), BuildSpecError> {
        let mut children = children.into_iter().peekable();
        if children.peek().is_none() {
            return self.empty(el);
        }
        let end = el.0.to_end().into_owned();
        self.start(el)?;
        for child in children {
            self.empty(child)?;
        }
        self.write(Event::End(end))
    }

    /// Writes `body` on its own lines inside the open element.
    fn text(&mut self, body: &str) -> Result<(), BuildSpecError> {
        self.write(Event::Text(BytesText::new(&format!("\n{body}\n"))))
    }

    fn finish(self) -> Result<String, BuildSpecError> {
        let mut xml = String::from_utf8(self.0.into_inner())
            .map_err(|e| BuildSpecError::XmlWrite(format!("UTF-8 encoding error: {e}")))?;
        if !xml.ends_with('\n') {
            xml.push('\n');
        }
        Ok(xml)
    }
}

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
/// Always writes explicit `resistancePenalty` and `enemyIsBoss` from `milestone`
/// rather than relying on PoB2 endgame defaults (§6.5).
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

    let ws0 = sorted_dedup(spec.tree.nodes.clone());
    let ws1 = sorted_dedup(spec.tree.weapon_set_1.clone());
    let ws2 = sorted_dedup(spec.tree.weapon_set_2.clone());
    let ws3 = sorted_dedup(spec.tree.weapon_set_3.clone());
    check_disjoint_sets([&ws0, &ws1, &ws2, &ws3])?;

    let mut all_nodes = [ws0, ws1.clone(), ws2.clone(), ws3.clone()].concat();
    all_nodes.push(class_info.start_node_id);
    all_nodes.extend(ascend_info.map(|asc| asc.start_node_id));
    let all_nodes = sorted_dedup(all_nodes);

    let str_nodes = sorted_dedup(spec.tree.attributes.str.clone());
    let dex_nodes = sorted_dedup(spec.tree.attributes.dex.clone());
    let int_nodes = sorted_dedup(spec.tree.attributes.int.clone());
    check_disjoint_attributes(&str_nodes, &dex_nodes, &int_nodes)?;

    let mut item_key_to_id: HashMap<&str, usize> = HashMap::with_capacity(spec.items.len());
    let mut slot_to_key: HashMap<&str, &str> = HashMap::with_capacity(spec.items.len());
    for (id, item) in (1..).zip(&spec.items) {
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

    let mut sockets = Vec::with_capacity(spec.tree.jewels.len());
    for (&node_id, item_key) in &spec.tree.jewels {
        let item_id = item_key_to_id.get(item_key.as_str()).ok_or_else(|| {
            BuildSpecError::UnknownJewelItemKey {
                node_id,
                item_key: item_key.clone(),
            }
        })?;
        sockets.push(
            Element::new("Socket")
                .attr("nodeId", node_id)
                .attr("itemId", item_id),
        );
    }

    for group in &spec.skills {
        if let Some(&set) = group.sets.iter().find(|set| !(1..=3).contains(*set)) {
            return Err(BuildSpecError::InvalidWeaponSet { set });
        }
        if group
            .gems
            .iter()
            .any(|gem| gem_id(gem).is_none() && gem_skill_id(gem).is_none())
        {
            return Err(BuildSpecError::EmptyGemId);
        }
    }

    let merged_config = build_effective_config(spec, milestone, options.apply_uptime_claims)?;
    let mut out = XmlOut::new();

    out.write(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))?;
    out.start(Element::new("PathOfBuilding2"))?;

    let creatures = [
        ("Spectre", &spec.spectres),
        ("BeastCompanion", &spec.beast_companions),
    ]
    .into_iter()
    .flat_map(|(tag, ids)| {
        ids.iter()
            .filter(|id| !id.is_empty())
            .map(move |id| Element::new(tag).attr("id", id))
    });
    out.list(
        Element::new("Build")
            .attr("level", spec.character.level)
            .attr("targetVersion", TARGET_VERSION)
            .attr("className", class_info.name)
            .attr(
                "ascendClassName",
                ascend_info.map_or("None", |a| a.display_name),
            )
            .attr("mainSocketGroup", spec.character.main_socket_group.max(1))
            .attr("viewMode", "TREE")
            .attr("characterLevelAutoMode", false),
        creatures,
    )?;

    out.start(Element::new("Tree").attr("activeSpec", 1))?;
    out.start(
        Element::new("Spec")
            .attr("treeVersion", TREE_VERSION)
            .attr("classId", class_info.integer_id)
            .attr(
                "ascendClassId",
                ascend_info.map_or(0, |a| a.ascend_class_id),
            )
            .attr("classInternalId", class_info.integer_id)
            .attr(
                "ascendancyInternalId",
                ascend_info.map_or("", |a| a.internal_id),
            )
            .attr("secondaryAscendClassId", 0)
            .attr("nodes", join_ids(&all_nodes))
            .attr(
                "masteryEffects",
                format_mastery_effects(&spec.tree.mastery_effects),
            ),
    )?;
    for (tag, set_nodes) in [
        ("WeaponSet1", ws1),
        ("WeaponSet2", ws2),
        ("WeaponSet3", ws3),
    ] {
        if !set_nodes.is_empty() {
            out.empty(Element::new(tag).attr("nodes", join_ids(&set_nodes)))?;
        }
    }
    out.list(Element::new("Sockets"), sockets)?;
    out.start(Element::new("Overrides"))?;
    for (node_id, effect_id) in &spec.tree.variants {
        out.empty(
            Element::new("VariantOverride")
                .attr("nodeId", node_id)
                .attr("effectId", effect_id),
        )?;
    }
    out.list(
        Element::new("AttributeOverride")
            .attr("strNodes", join_ids(&str_nodes))
            .attr("dexNodes", join_ids(&dex_nodes))
            .attr("intNodes", join_ids(&int_nodes)),
        spec.tree
            .attributes
            .other
            .iter()
            .map(|(id, dn)| Element::new("other").attr("id", id).attr("dn", dn)),
    )?;
    out.end("Overrides")?;
    out.end("Spec")?;
    out.end("Tree")?;

    out.start(
        Element::new("Skills")
            .attr("activeSkillSet", 1)
            .attr("defaultGemLevel", "normalMaximum")
            .attr("defaultGemQuality", 0)
            .attr("sortGemsByDPS", true)
            .attr("showSupportGemTypes", "ALL")
            .attr("sortGemsByDPSField", "CombinedDPS")
            .attr("showLegacyGems", false),
    )?;
    out.start(Element::new("SkillSet").attr("id", 1))?;
    for group in &spec.skills {
        let on_set = |set| group.sets.is_empty() || group.sets.contains(&set);
        let main_active = group.main_active_skill.max(1);
        let skill = Element::new("Skill")
            .attr("enabled", group.enabled)
            .attr("set1", on_set(1))
            .attr("set2", on_set(2))
            .attr("set3", on_set(3))
            .attr("includeInFullDPS", group.full_dps)
            .attr("mainActiveSkill", main_active)
            .attr("mainActiveSkillCalcs", main_active)
            .attr_opt("label", group.label.as_ref())
            .attr_opt("slot", group.slot.as_ref())
            .attr_opt("source", group.source.as_ref())
            .attr_opt("groupCount", group.group_count);
        if group.gems.is_empty() {
            out.empty(skill)?;
        } else {
            out.start(skill)?;
            for gem in &group.gems {
                write_gem_xml(&mut out, gem)?;
            }
            out.end("Skill")?;
        }
    }
    out.end("SkillSet")?;
    out.end("Skills")?;

    out.start(
        Element::new("Items")
            .attr("activeItemSet", 1)
            .attr("weaponSet", spec.character.weapon_set)
            .attr("showStatDifferences", true),
    )?;
    for (id, item) in (1..).zip(&spec.items) {
        let mut el = Element::new("Item")
            .attr("id", id)
            .attr_opt("variant", item.variant);
        for (key, &alt) in VARIANT_ALT_ATTRS.into_iter().zip(&item.variant_alts) {
            el = el.attr_opt(key, (alt > 0).then_some(alt));
        }
        out.start(el)?;
        out.text(&normalize_item_raw(&item.raw))?;
        for (mod_id, range) in &item.mod_ranges {
            out.empty(
                Element::new("ModRange")
                    .attr("id", mod_id)
                    .attr("range", range),
            )?;
        }
        out.end("Item")?;
    }
    out.start(
        Element::new("ItemSet")
            .attr("id", 1)
            .attr("title", "Default")
            .attr("weaponSet", spec.character.weapon_set),
    )?;
    for (id, item) in (1..).zip(&spec.items) {
        if let Some(slot_name) = item.slot.as_deref().filter(|s| !s.is_empty()) {
            out.empty(
                Element::new("Slot")
                    .attr("name", slot_name)
                    .attr("itemId", id)
                    .attr_opt("active", item.active.then_some(true))
                    .attr_opt("note", item.note.as_ref()),
            )?;
        }
    }
    for (slot_name, rune_name) in &spec.runes {
        out.empty(
            Element::new("RuneSlot")
                .attr("slotName", slot_name)
                .attr("runeName", rune_name),
        )?;
    }
    out.end("ItemSet")?;
    out.end("Items")?;

    out.start(Element::new("Config").attr("activeConfigSet", 1))?;
    out.start(
        Element::new("ConfigSet")
            .attr("id", 1)
            .attr("title", "Default"),
    )?;
    for (name, value) in &merged_config {
        let input = Element::new("Input").attr("name", name);
        out.empty(match value {
            ConfigValue::Bool(b) => input.attr("boolean", b),
            ConfigValue::Int(i) => input.attr("number", i),
            ConfigValue::Float(f) => input.attr("number", format_number_for_pob(*f)),
            ConfigValue::String(s) => input.attr("string", s),
        })?;
    }
    for block in &spec.custom_modifier_blocks {
        let text = normalize_custom_mod_text(&block.text);
        if text.is_empty() {
            continue;
        }
        let title = if block.title.is_empty() {
            "Default"
        } else {
            &block.title
        };
        out.start(
            Element::new("CustomModifierBlock")
                .attr("enabled", block.enabled)
                .attr("title", title),
        )?;
        out.text(&text)?;
        out.end("CustomModifierBlock")?;
    }
    out.end("ConfigSet")?;
    out.end("Config")?;

    out.end("PathOfBuilding2")?;
    out.finish()
}

fn gem_id(gem: &GemSpec) -> Option<&str> {
    Some(gem.id.as_str()).filter(|s| !s.trim().is_empty())
}

fn gem_skill_id(gem: &GemSpec) -> Option<&str> {
    gem.skill_id.as_deref().filter(|s| !s.trim().is_empty())
}

fn write_gem_xml(out: &mut XmlOut, gem: &GemSpec) -> Result<(), BuildSpecError> {
    let el = Element::new("Gem")
        .attr_opt("gemId", gem_id(gem))
        .attr_opt("skillId", gem_skill_id(gem))
        .attr_opt(
            "nameSpec",
            gem.name_spec.as_deref().filter(|s| !s.is_empty()),
        )
        .attr_opt("variantId", gem.variant_id.as_ref())
        .attr("level", gem.level.max(1))
        .attr("quality", gem.quality)
        .attr("enabled", gem.enabled)
        .attr_opt("enableGlobal1", (!gem.enable_global1).then_some(false))
        .attr_opt("enableGlobal2", gem.enable_global2.then_some(true))
        .attr("count", gem.count.unwrap_or(1))
        .attr_opt("corrupted", gem.corrupted.then_some(true))
        .attr_opt(
            "corruptLevel",
            Some(gem.corrupt_level).filter(|&level| level != 0),
        )
        .attr_opt("skillPart", gem.skill_part)
        .attr_opt("skillPartCalcs", gem.skill_part_calcs)
        .attr_opt("skillStageCount", gem.skill_stage_count)
        .attr_opt("skillStageCountCalcs", gem.skill_stage_count_calcs)
        .attr_opt("skillMineCount", gem.skill_mine_count)
        .attr_opt("skillMineCountCalcs", gem.skill_mine_count_calcs)
        .attr_opt("skillMinion", gem.skill_minion.as_ref())
        .attr_opt("skillMinionCalcs", gem.skill_minion_calcs.as_ref())
        .attr_opt("skillMinionItemSet", gem.skill_minion_item_set)
        .attr_opt("skillMinionItemSetCalcs", gem.skill_minion_item_set_calcs)
        .attr_opt("skillMinionSkill", gem.skill_minion_skill)
        .attr_opt("skillMinionSkillCalcs", gem.skill_minion_skill_calcs)
        .attr_opt("note", gem.note.as_ref());

    if gem.stat_set.is_empty()
        && gem.stat_set_calcs.is_empty()
        && gem.minion_skill_stat_set_lookup.is_empty()
        && gem.minion_skill_stat_set_lookup_calcs.is_empty()
    {
        return out.empty(el);
    }

    out.start(el)?;
    for (tag, map) in [
        ("StatSetIndex", &gem.stat_set),
        ("StatSetCalcsIndex", &gem.stat_set_calcs),
    ] {
        for (granted_effect, index) in map {
            out.empty(
                Element::new(tag)
                    .attr("grantedEffect", granted_effect)
                    .attr("index", index),
            )?;
        }
    }
    for (tag, lookup) in [
        ("MinionSkillIndexLookup", &gem.minion_skill_stat_set_lookup),
        (
            "MinionSkillIndexLookupCalcs",
            &gem.minion_skill_stat_set_lookup_calcs,
        ),
    ] {
        for (granted_effect, map) in lookup {
            out.start(Element::new(tag).attr("grantedEffect", granted_effect))?;
            for (skill_index, stat_set_index) in map {
                out.empty(
                    Element::new("MinionSkillIndexMap")
                        .attr("skillIndex", skill_index)
                        .attr("statSetIndex", stat_set_index),
                )?;
            }
            out.end(tag)?;
        }
    }
    out.end("Gem")
}

fn build_effective_config<'a>(
    spec: &'a BuildSpec,
    milestone: &MilestoneContext,
    apply_uptime_claims: bool,
) -> Result<BTreeMap<&'a str, ConfigValue>, BuildSpecError> {
    let mut map = BTreeMap::from([
        (
            "resistancePenalty",
            ConfigValue::Int(i64::from(milestone.resistance_penalty)),
        ),
        (
            "enemyIsBoss",
            ConfigValue::String(milestone.enemy_is_boss.clone()),
        ),
    ]);
    map.extend(spec.config.iter().map(|(k, v)| (k.as_str(), v.clone())));

    if apply_uptime_claims {
        for claim in &spec.uptime_claims {
            let var = claim.var.as_str();
            if !var.starts_with("Flask ") && !var.starts_with("Charm ") {
                map.insert(var, claim.value.clone());
            }
        }
    }

    for (name, value) in &map {
        if let ConfigValue::Float(f) = value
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
    SpecAttributeOverride,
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
    let decoder = reader.decoder();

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
    let mut skill_sets: Vec<(u32, Vec<SkillGroup>)> = Vec::new();
    let mut legacy_skills: Vec<SkillGroup> = Vec::new();
    let mut cur_skill_set: Option<(u32, Vec<SkillGroup>)> = None;
    let mut cur_skill: Option<SkillGroup> = None;
    let mut cur_skill_removed = false;
    let mut cur_gem: Option<GemSpec> = None;
    let mut cur_minion_lookup_ge: Option<String> = None;

    let mut active_item_set_id: u32 = 1;
    let mut items_weapon_set: Option<u8> = None;
    let mut items: Vec<ItemSpec> = Vec::new();
    let mut id_to_index: HashMap<u32, usize> = HashMap::new();
    let mut cur_item: Option<(u32, ItemSpec)> = None;
    let mut item_sets: Vec<(u32, ParsedItemSetXml)> = Vec::new();
    let mut legacy_item_set = ParsedItemSetXml::default();
    let mut cur_item_set: Option<(u32, ParsedItemSetXml)> = None;

    let mut active_config_set_id: u32 = 1;
    let mut config_sets: Vec<(u32, ParsedConfigSetXml)> = Vec::new();
    let mut legacy_config_set = ParsedConfigSetXml::default();
    let mut cur_config_set: Option<(u32, ParsedConfigSetXml)> = None;
    let mut cur_custom_mod: Option<CustomModifierBlock> = None;

    loop {
        let event = reader.read_event().map_err(|err| {
            BuildSpecError::XmlParse(format!(
                "XML parse error at byte {}: {err}",
                reader.error_position()
            ))
        })?;
        let is_empty = matches!(event, Event::Empty(_));
        match &event {
            Event::Start(e) | Event::Empty(e) => {
                let name = e.name();
                let tag = std::str::from_utf8(name.as_ref()).map_err(|err| {
                    BuildSpecError::XmlParse(format!("invalid UTF-8 tag name: {err}"))
                })?;
                let attrs = || Attrs::read(e, decoder);
                let Some(&parent) = stack.last() else {
                    if tag != "PathOfBuilding2" {
                        let slash = if is_empty { "/" } else { "" };
                        return Err(BuildSpecError::InvalidXml(format!(
                            "expected <PathOfBuilding2> root element, found <{tag}{slash}>"
                        )));
                    }
                    saw_root = true;
                    if !is_empty {
                        stack.push(Section::Root);
                    }
                    continue;
                };
                let section = match (parent, tag) {
                    (Section::Root, "Build") => {
                        let attrs = attrs()?;
                        build_level = attrs.parse("level").unwrap_or(build_level);
                        build_class_name = attrs.non_empty("className").or(build_class_name);
                        build_ascend_name = attrs.string("ascendClassName").or(build_ascend_name);
                        build_main_socket_group = attrs
                            .parse("mainSkillIndex")
                            .or(attrs.parse("mainSocketGroup"))
                            .unwrap_or(build_main_socket_group);
                        Section::Build
                    }
                    (Section::Build, "Spectre") => {
                        spectres.extend(attrs()?.non_empty("id"));
                        Section::Ignored
                    }
                    (Section::Build, "BeastCompanion") => {
                        beast_companions.extend(attrs()?.non_empty("id"));
                        Section::Ignored
                    }
                    (Section::Root, "Tree") => {
                        active_spec_idx = attrs()?.parse("activeSpec").unwrap_or(active_spec_idx);
                        Section::Tree
                    }
                    (Section::Tree | Section::Root, "Spec") => {
                        cur_spec = Some(ParsedSpecXml::from_attrs(&attrs()?));
                        Section::Spec
                    }
                    (Section::Spec, "Sockets") => Section::SpecSockets,
                    (Section::Spec, "Overrides") => Section::SpecOverrides,
                    (Section::Spec, "WeaponSet1" | "WeaponSet2" | "WeaponSet3") => {
                        let nodes = attrs()?.node_list("nodes");
                        if let Some(spec) = cur_spec.as_mut() {
                            match tag {
                                "WeaponSet1" => spec.weapon_set_1.extend(nodes),
                                "WeaponSet2" => spec.weapon_set_2.extend(nodes),
                                _ => spec.weapon_set_3.extend(nodes),
                            }
                        }
                        Section::Ignored
                    }
                    (Section::SpecSockets, "Socket") => {
                        let attrs = attrs()?;
                        let pair = attrs.parse("nodeId").zip(attrs.parse("itemId"));
                        if let Some(spec) = cur_spec.as_mut() {
                            spec.sockets.extend(pair);
                        }
                        Section::Ignored
                    }
                    (Section::SpecOverrides, "AttributeOverride") => {
                        let attrs = attrs()?;
                        if let Some(spec) = cur_spec.as_mut() {
                            spec.str_nodes.extend(attrs.node_list("strNodes"));
                            spec.dex_nodes.extend(attrs.node_list("dexNodes"));
                            spec.int_nodes.extend(attrs.node_list("intNodes"));
                        }
                        Section::SpecAttributeOverride
                    }
                    (Section::SpecAttributeOverride, "other") => {
                        let attrs = attrs()?;
                        let pair = attrs.parse("id").zip(attrs.non_empty("dn"));
                        if let Some(spec) = cur_spec.as_mut() {
                            spec.other_attrs.extend(pair);
                        }
                        Section::Ignored
                    }
                    (Section::SpecOverrides, "VariantOverride") => {
                        let attrs = attrs()?;
                        let pair = attrs.parse::<u32>("nodeId").zip(attrs.parse("effectId"));
                        if let Some(spec) = cur_spec.as_mut() {
                            spec.variants.extend(pair);
                        }
                        Section::Ignored
                    }
                    (Section::Root, "Skills") => {
                        active_skill_set_id = attrs()?
                            .parse("activeSkillSet")
                            .unwrap_or(active_skill_set_id);
                        Section::Skills
                    }
                    (Section::Skills, "SkillSet") => {
                        cur_skill_set = Some((attrs()?.parse("id").unwrap_or(1), Vec::new()));
                        Section::SkillSet
                    }
                    (Section::Skills | Section::SkillSet, "Skill") => {
                        let attrs = attrs()?;
                        cur_skill_removed = attrs.flag("removed");
                        cur_skill = Some(parse_skill(&attrs));
                        Section::Skill
                    }
                    (Section::Skill, "Gem") => {
                        cur_gem = Some(parse_gem(&attrs()?));
                        Section::Gem
                    }
                    (Section::Gem, "StatSetIndex" | "StatSetCalcsIndex") => {
                        let attrs = attrs()?;
                        let pair = attrs.non_empty("grantedEffect").zip(attrs.parse("index"));
                        if let Some(gem) = cur_gem.as_mut() {
                            if tag == "StatSetIndex" {
                                gem.stat_set.extend(pair);
                            } else {
                                gem.stat_set_calcs.extend(pair);
                            }
                        }
                        Section::Ignored
                    }
                    (Section::Gem, "MinionSkillIndexLookup") => {
                        cur_minion_lookup_ge = attrs()?.non_empty("grantedEffect");
                        Section::MinionSkillIndexLookup
                    }
                    (Section::Gem, "MinionSkillIndexLookupCalcs") => {
                        cur_minion_lookup_ge = attrs()?.non_empty("grantedEffect");
                        Section::MinionSkillIndexLookupCalcs
                    }
                    (
                        Section::MinionSkillIndexLookup | Section::MinionSkillIndexLookupCalcs,
                        "MinionSkillIndexMap",
                    ) => {
                        if let (Some(gem), Some(granted_effect)) =
                            (cur_gem.as_mut(), &cur_minion_lookup_ge)
                        {
                            let attrs = attrs()?;
                            let lookup = if parent == Section::MinionSkillIndexLookup {
                                &mut gem.minion_skill_stat_set_lookup
                            } else {
                                &mut gem.minion_skill_stat_set_lookup_calcs
                            };
                            if let (Some(skill), Some(stat_set)) =
                                (attrs.parse("skillIndex"), attrs.parse("statSetIndex"))
                            {
                                lookup
                                    .entry(granted_effect.clone())
                                    .or_default()
                                    .insert(skill, stat_set);
                            }
                        }
                        Section::Ignored
                    }
                    (Section::Root, "Items") => {
                        let attrs = attrs()?;
                        active_item_set_id =
                            attrs.parse("activeItemSet").unwrap_or(active_item_set_id);
                        items_weapon_set = parse_weapon_set(&attrs);
                        Section::Items
                    }
                    (Section::Items, "Item") => {
                        cur_item = Some(parse_item(&attrs()?));
                        Section::Item
                    }
                    (Section::Item, "ModRange") => {
                        let attrs = attrs()?;
                        let pair = attrs.parse("id").zip(attrs.non_empty("range"));
                        if let Some((_, item)) = cur_item.as_mut() {
                            item.mod_ranges.extend(pair);
                        }
                        Section::Ignored
                    }
                    (Section::Items, "ItemSet") => {
                        let attrs = attrs()?;
                        cur_item_set = Some((
                            attrs.parse("id").unwrap_or(1),
                            ParsedItemSetXml {
                                weapon_set: parse_weapon_set(&attrs),
                                ..Default::default()
                            },
                        ));
                        Section::ItemSet
                    }
                    (Section::Items | Section::ItemSet, "Slot") => {
                        cur_item_set
                            .as_mut()
                            .map_or(&mut legacy_item_set, |(_, set)| set)
                            .slots
                            .extend(ParsedSlotXml::from_attrs(&attrs()?));
                        Section::Ignored
                    }
                    (Section::ItemSet, "RuneSlot") => {
                        let attrs = attrs()?;
                        let rune = attrs.non_empty("runeName").filter(|v| v != "None");
                        if let Some((_, set)) = cur_item_set.as_mut() {
                            set.runes.extend(attrs.non_empty("slotName").zip(rune));
                        }
                        Section::Ignored
                    }
                    (Section::Root, "Config") => {
                        active_config_set_id = attrs()?
                            .parse("activeConfigSet")
                            .unwrap_or(active_config_set_id);
                        Section::Config
                    }
                    (Section::Config, "ConfigSet") => {
                        let id = attrs()?.parse("id").unwrap_or(1);
                        cur_config_set = Some((id, ParsedConfigSetXml::default()));
                        Section::ConfigSet
                    }
                    (Section::Config | Section::ConfigSet, "Input") => {
                        let (name, value) = parse_config_input(&attrs()?)?;
                        cur_config_set
                            .as_mut()
                            .map_or(&mut legacy_config_set, |(_, set)| set)
                            .inputs
                            .insert(name, value);
                        Section::Ignored
                    }
                    (Section::Config | Section::ConfigSet, "CustomModifierBlock") => {
                        let attrs = attrs()?;
                        cur_custom_mod = Some(CustomModifierBlock {
                            title: attrs
                                .non_empty("title")
                                .unwrap_or_else(|| "Default".to_string()),
                            enabled: attrs.flag_or("enabled", true),
                            text: String::new(),
                        });
                        Section::CustomModifierBlock
                    }
                    _ => Section::Ignored,
                };
                stack.push(section);
            }
            Event::Text(_) | Event::CData(_) => {
                let target = match stack.last() {
                    Some(Section::Item) => {
                        cur_item.as_mut().map(|(_, item)| (&mut item.raw, "item"))
                    }
                    Some(Section::CustomModifierBlock) => cur_custom_mod
                        .as_mut()
                        .map(|block| (&mut block.text, "custom modifier")),
                    _ => None,
                };
                match (target, &event) {
                    (Some((out, kind)), Event::Text(e)) => {
                        out.push_str(&e.unescape().map_err(|err| {
                            BuildSpecError::XmlParse(format!(
                                "failed to unescape {kind} text: {err}"
                            ))
                        })?);
                    }
                    (Some((out, _)), Event::CData(e)) => {
                        out.push_str(std::str::from_utf8(e).map_err(|err| {
                            BuildSpecError::XmlParse(format!("invalid UTF-8 in CDATA: {err}"))
                        })?);
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
        if !is_empty && !matches!(event, Event::End(_)) {
            continue;
        }
        match stack.pop() {
            Some(Section::Spec) => specs.extend(cur_spec.take()),
            Some(Section::MinionSkillIndexLookup | Section::MinionSkillIndexLookupCalcs) => {
                cur_minion_lookup_ge = None;
            }
            Some(Section::Gem) => {
                if let Some(skill) = cur_skill.as_mut() {
                    skill.gems.extend(cur_gem.take());
                }
            }
            Some(Section::Skill) => {
                let skill = cur_skill.take().filter(|_| !cur_skill_removed);
                cur_skill_set
                    .as_mut()
                    .map_or(&mut legacy_skills, |(_, skills)| skills)
                    .extend(skill);
            }
            Some(Section::SkillSet) => skill_sets.extend(cur_skill_set.take()),
            Some(Section::Item) => {
                if let Some((id, mut item)) = cur_item.take() {
                    item.raw = normalize_item_raw(&item.raw);
                    id_to_index.insert(id, items.len());
                    items.push(item);
                }
            }
            Some(Section::ItemSet) => item_sets.extend(cur_item_set.take()),
            Some(Section::CustomModifierBlock) => {
                if let Some(mut block) = cur_custom_mod.take() {
                    block.text = normalize_custom_mod_text(&block.text);
                    cur_config_set
                        .as_mut()
                        .map_or(&mut legacy_config_set, |(_, set)| set)
                        .custom_modifier_blocks
                        .extend(Some(block).filter(|b| !b.text.is_empty()));
                }
            }
            Some(Section::ConfigSet) => config_sets.extend(cur_config_set.take()),
            _ => {}
        }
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

    let ascend_info = if let Some(internal_id) = &active_spec.ascendancy_internal_id {
        lookup_ascendancy(internal_id)
    } else if let Some(asc_id) = active_spec.ascend_class_id {
        lookup_ascendancy_by_legacy_id(&class_name, asc_id)
    } else {
        build_ascend_name
            .as_deref()
            .and_then(lookup_ascendancy_by_name)
    };

    let ascendancy = ascend_info
        .map(|a| a.internal_id.to_string())
        .or(active_spec.ascendancy_internal_id)
        .unwrap_or_default();

    let ws1 = sorted_dedup(active_spec.weapon_set_1);
    let ws2 = sorted_dedup(active_spec.weapon_set_2);
    let ws3 = sorted_dedup(active_spec.weapon_set_3);
    let class_start = class_info.map(|c| c.start_node_id);
    let ascend_start = ascend_info.map(|a| a.start_node_id);

    active_spec.all_nodes.retain(|id| {
        ws1.binary_search(id).is_err()
            && ws2.binary_search(id).is_err()
            && ws3.binary_search(id).is_err()
            && Some(*id) != class_start
            && Some(*id) != ascend_start
    });

    let (mut skills, main_socket_group) = filter_generated_skills_remapping_main(
        active_set(skill_sets, active_skill_set_id, legacy_skills),
        build_main_socket_group.max(1),
    );

    let item_set = active_set(item_sets, active_item_set_id, legacy_item_set);
    let weapon_set = item_set
        .weapon_set
        .or(items_weapon_set)
        .unwrap_or(1)
        .clamp(1, 3);

    let mut slot_item_index: HashMap<(u32, String), usize> = HashMap::new();
    let mut dup_counter = 0usize;
    for slot in item_set.slots {
        if slot.item_id == 0 {
            continue;
        }
        let Some(&first) = id_to_index.get(&slot.item_id) else {
            continue;
        };
        let idx = if items[first].slot.is_none() {
            first
        } else {
            let mut copy = items[first].clone();
            dup_counter += 1;
            copy.key = format!("item-{}-dup-{dup_counter}", slot.item_id);
            items.push(copy);
            items.len() - 1
        };
        slot_item_index.insert((slot.item_id, slot.name.clone()), idx);
        let item = &mut items[idx];
        item.slot = Some(slot.name);
        item.active = slot.active;
        item.note = slot.note;
    }

    for group in &mut skills {
        if let Some(src) = &group.source
            && let Some(rest) = src.strip_prefix("Item:")
            && let Some((id_str, suffix)) = rest.split_once(':')
            && let Ok(old_id) = id_str.parse::<u32>()
        {
            let by_slot = group
                .slot
                .as_ref()
                .and_then(|s| slot_item_index.get(&(old_id, s.clone())));
            if let Some(&idx) = by_slot.or_else(|| id_to_index.get(&old_id))
                && idx + 1 != old_id as usize
            {
                group.source = Some(format!("Item:{}:{suffix}", idx + 1));
            }
        }
    }

    let jewels = active_spec
        .sockets
        .into_iter()
        .filter(|&(_, item_id)| item_id > 0)
        .filter_map(|(node_id, item_id)| {
            Some((node_id, items[*id_to_index.get(&item_id)?].key.clone()))
        })
        .collect();

    let config_set = active_set(config_sets, active_config_set_id, legacy_config_set);

    Ok(BuildSpec {
        meta: MetaSpec::default(),
        character: CharacterSpec {
            class: class_name,
            ascendancy,
            level: build_level.clamp(1, 100),
            main_socket_group,
            weapon_set,
        },
        tree: TreeSpec {
            nodes: sorted_dedup(active_spec.all_nodes),
            weapon_set_1: ws1,
            weapon_set_2: ws2,
            weapon_set_3: ws3,
            attributes: AttributeOverrides {
                str: sorted_dedup(active_spec.str_nodes),
                dex: sorted_dedup(active_spec.dex_nodes),
                int: sorted_dedup(active_spec.int_nodes),
                other: active_spec.other_attrs,
            },
            variants: active_spec.variants,
            jewels,
            mastery_effects: active_spec.mastery_effects,
            ..TreeSpec::default()
        },
        skills,
        items,
        runes: item_set.runes,
        starter_gear: StarterGearSpec::default(),
        objective: ObjectiveSpec::default(),
        answers: Vec::new(),
        config: config_set.inputs,
        custom_modifier_blocks: config_set.custom_modifier_blocks,
        spectres,
        beast_companions,
        uptime_claims: Vec::new(),
    })
}

/// The set with the active id, else the first set, else `legacy` for documents without sets.
fn active_set<T>(mut sets: Vec<(u32, T)>, active_id: u32, legacy: T) -> T {
    if sets.is_empty() {
        return legacy;
    }
    let pos = sets.iter().position(|(id, _)| *id == active_id);
    sets.swap_remove(pos.unwrap_or(0)).1
}
