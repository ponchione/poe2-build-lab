use std::collections::{BTreeMap, HashMap};
use std::io::Cursor;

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
    ParsedConfigSetXml, ParsedItemSetXml, ParsedItemXml, ParsedSkillSetXml, ParsedSlotXml,
    ParsedSpecXml, apply_attribute_override_attrs, apply_build_attrs, apply_config_input_attrs,
    apply_rune_slot_attrs, apply_socket_attrs, apply_variant_override_attrs, apply_weapon_set_tag,
    attr_non_empty_string, attr_parse, parse_custom_mod_attrs, parse_item_attrs,
    parse_item_set_attrs, parse_items_header_attrs, parse_slot_attrs, parse_spec_attrs,
};
use super::xml_fmt::{
    IntBuf, bool_str, check_disjoint_attributes, check_disjoint_sets, format_mastery_effects,
    format_number_for_pob, join_u32_slice, normalize_custom_mod_text_into, normalize_item_raw_into,
    sorted_dedup_owned_u32, sorted_dedup_u32,
};
use super::xml_skills::{
    apply_attribute_other_attrs, apply_item_mod_range_attrs, apply_minion_skill_map_attrs,
    apply_stat_set_attrs, filter_generated_skills_remapping_main, parse_gem_attrs,
    parse_skill_attrs,
};

const TARGET_VERSION: &str = "0_1";
const TREE_VERSION: &str = "1_0";

struct XmlOut(Writer<Cursor<Vec<u8>>>);

impl XmlOut {
    fn new() -> Self {
        Self(Writer::new_with_indent(
            Cursor::new(Vec::with_capacity(16 * 1024)),
            b'\t',
            1,
        ))
    }

    fn write(&mut self, ev: Event<'_>) -> Result<(), BuildSpecError> {
        self.0
            .write_event(ev)
            .map_err(|e| BuildSpecError::XmlWrite(e.to_string()))
    }

    fn start(&mut self, el: BytesStart<'_>) -> Result<(), BuildSpecError> {
        self.write(Event::Start(el))
    }

    fn empty(&mut self, el: BytesStart<'_>) -> Result<(), BuildSpecError> {
        self.write(Event::Empty(el))
    }

    fn start_kv(&mut self, tag: &str, attrs: &[(&str, &str)]) -> Result<(), BuildSpecError> {
        let mut el = BytesStart::new(tag);
        for &(k, v) in attrs {
            el.push_attribute((k, v));
        }
        self.start(el)
    }

    fn empty_kv(&mut self, tag: &str, attrs: &[(&str, &str)]) -> Result<(), BuildSpecError> {
        let mut el = BytesStart::new(tag);
        for &(k, v) in attrs {
            el.push_attribute((k, v));
        }
        self.empty(el)
    }

    fn end(&mut self, tag: &str) -> Result<(), BuildSpecError> {
        self.write(Event::End(BytesEnd::new(tag)))
    }

    fn text(&mut self, s: &str) -> Result<(), BuildSpecError> {
        self.write(Event::Text(BytesText::new(s)))
    }

    fn finish(self) -> Result<String, BuildSpecError> {
        let mut xml = String::from_utf8(self.0.into_inner().into_inner())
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
    let mut out = XmlOut::new();
    let mut ib = IntBuf::new();
    let mut text_buf = String::with_capacity(512);

    out.write(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))?;
    out.start_kv("PathOfBuilding2", &[])?;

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
            out.empty(build_el)?;
        } else {
            out.start(build_el)?;
            for (tag, list) in [
                ("Spectre", &spec.spectres),
                ("BeastCompanion", &spec.beast_companions),
            ] {
                for id in list.iter().map(String::as_str).filter(|s| !s.is_empty()) {
                    out.empty_kv(tag, &[("id", id)])?;
                }
            }
            out.end("Build")?;
        }
    }

    {
        out.start_kv("Tree", &[("activeSpec", "1")])?;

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
        out.start(spec_el)?;

        for (tag, set_nodes) in [
            ("WeaponSet1", ws1.as_slice()),
            ("WeaponSet2", ws2.as_slice()),
            ("WeaponSet3", ws3.as_slice()),
        ] {
            if !set_nodes.is_empty() {
                let csv = join_u32_slice(set_nodes);
                out.empty_kv(tag, &[("nodes", csv.as_str())])?;
            }
        }

        if resolved_jewels.is_empty() {
            out.empty_kv("Sockets", &[])?;
        } else {
            out.start_kv("Sockets", &[])?;
            for &(node_id, item_id) in &resolved_jewels {
                let mut sock_el = BytesStart::new("Socket");
                sock_el.push_attribute(("nodeId", ib.fmt_u32(node_id)));
                sock_el.push_attribute(("itemId", ib.fmt_u32(item_id)));
                out.empty(sock_el)?;
            }
            out.end("Sockets")?;
        }

        out.start_kv("Overrides", &[])?;
        for (&node_id, &effect_id) in &spec.tree.variants {
            let mut var_el = BytesStart::new("VariantOverride");
            var_el.push_attribute(("nodeId", ib.fmt_u32(node_id)));
            var_el.push_attribute(("effectId", ib.fmt_u32(effect_id)));
            out.empty(var_el)?;
        }
        {
            let str_csv = join_u32_slice(&str_nodes);
            let dex_csv = join_u32_slice(&dex_nodes);
            let int_csv = join_u32_slice(&int_nodes);
            let attrs = [
                ("strNodes", str_csv.as_str()),
                ("dexNodes", dex_csv.as_str()),
                ("intNodes", int_csv.as_str()),
            ];
            if spec.tree.attributes.other.is_empty() {
                out.empty_kv("AttributeOverride", &attrs)?;
            } else {
                out.start_kv("AttributeOverride", &attrs)?;
                for (&nid, dn) in &spec.tree.attributes.other {
                    out.empty_kv("other", &[("id", ib.fmt_u32(nid)), ("dn", dn.as_str())])?;
                }
                out.end("AttributeOverride")?;
            }
        }
        out.end("Overrides")?;
        out.end("Spec")?;
        out.end("Tree")?;
    }

    {
        out.start_kv(
            "Skills",
            &[
                ("activeSkillSet", "1"),
                ("defaultGemLevel", "normalMaximum"),
                ("defaultGemQuality", "0"),
                ("sortGemsByDPS", "true"),
                ("showSupportGemTypes", "ALL"),
                ("sortGemsByDPSField", "CombinedDPS"),
                ("showLegacyGems", "false"),
            ],
        )?;
        out.start_kv("SkillSet", &[("id", "1")])?;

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
            for (k, v) in [
                ("label", group.label.as_deref()),
                ("slot", group.slot.as_deref()),
                ("source", group.source.as_deref()),
            ] {
                if let Some(val) = v {
                    skill_el.push_attribute((k, val));
                }
            }
            if let Some(gc) = group.group_count {
                skill_el.push_attribute(("groupCount", ib.fmt_u32(gc)));
            }

            if group.gems.is_empty() {
                out.empty(skill_el)?;
            } else {
                out.start(skill_el)?;
                for gem in &group.gems {
                    write_gem_xml(&mut out, gem, &mut ib)?;
                }
                out.end("Skill")?;
            }
        }

        out.end("SkillSet")?;
        out.end("Skills")?;
    }

    {
        out.start_kv(
            "Items",
            &[
                ("activeItemSet", "1"),
                ("weaponSet", ib.fmt_u8(spec.character.weapon_set)),
                ("showStatDifferences", "true"),
            ],
        )?;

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
                if alt_val > 0 {
                    item_el.push_attribute((ALT_ATTRS[alt_idx], ib.fmt_u32(alt_val)));
                }
            }
            out.start(item_el)?;
            normalize_item_raw_into(&item.raw, &mut text_buf, true);
            out.text(&text_buf)?;
            for (&mod_id, range_str) in &item.mod_ranges {
                out.empty_kv(
                    "ModRange",
                    &[("id", ib.fmt_u32(mod_id)), ("range", range_str.as_str())],
                )?;
            }
            out.end("Item")?;
        }

        out.start_kv(
            "ItemSet",
            &[
                ("id", "1"),
                ("title", "Default"),
                ("weaponSet", ib.fmt_u8(spec.character.weapon_set)),
            ],
        )?;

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
                out.empty(slot_el)?;
            }
        }

        for (slot_name, rune_name) in &spec.runes {
            out.empty_kv(
                "RuneSlot",
                &[
                    ("slotName", slot_name.as_str()),
                    ("runeName", rune_name.as_str()),
                ],
            )?;
        }

        out.end("ItemSet")?;
        out.end("Items")?;
    }

    {
        out.start_kv("Config", &[("activeConfigSet", "1")])?;
        out.start_kv("ConfigSet", &[("id", "1"), ("title", "Default")])?;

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
            out.empty(inp_el)?;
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
            out.start_kv(
                "CustomModifierBlock",
                &[("enabled", bool_str(block.enabled)), ("title", title)],
            )?;
            out.text(&text_buf)?;
            out.end("CustomModifierBlock")?;
        }

        out.end("ConfigSet")?;
        out.end("Config")?;
    }

    out.end("PathOfBuilding2")?;
    out.finish()
}

fn write_gem_xml(out: &mut XmlOut, gem: &GemSpec, ib: &mut IntBuf) -> Result<(), BuildSpecError> {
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
    for (k, v) in [
        ("skillPart", gem.skill_part),
        ("skillPartCalcs", gem.skill_part_calcs),
        ("skillStageCount", gem.skill_stage_count),
        ("skillStageCountCalcs", gem.skill_stage_count_calcs),
        ("skillMineCount", gem.skill_mine_count),
        ("skillMineCountCalcs", gem.skill_mine_count_calcs),
    ] {
        if let Some(val) = v {
            gem_el.push_attribute((k, ib.fmt_u32(val)));
        }
    }
    for (k, v) in [
        ("skillMinion", gem.skill_minion.as_deref()),
        ("skillMinionCalcs", gem.skill_minion_calcs.as_deref()),
    ] {
        if let Some(val) = v {
            gem_el.push_attribute((k, val));
        }
    }
    for (k, v) in [
        ("skillMinionItemSet", gem.skill_minion_item_set),
        ("skillMinionItemSetCalcs", gem.skill_minion_item_set_calcs),
        ("skillMinionSkill", gem.skill_minion_skill),
        ("skillMinionSkillCalcs", gem.skill_minion_skill_calcs),
    ] {
        if let Some(val) = v {
            gem_el.push_attribute((k, ib.fmt_u32(val)));
        }
    }
    if let Some(note) = gem.note.as_deref() {
        gem_el.push_attribute(("note", note));
    }

    let has_children = !gem.stat_set.is_empty()
        || !gem.stat_set_calcs.is_empty()
        || !gem.minion_skill_stat_set_lookup.is_empty()
        || !gem.minion_skill_stat_set_lookup_calcs.is_empty();
    if !has_children {
        return out.empty(gem_el);
    }

    out.start(gem_el)?;
    for (tag, map) in [
        ("StatSetIndex", &gem.stat_set),
        ("StatSetCalcsIndex", &gem.stat_set_calcs),
    ] {
        for (ge, &idx) in map {
            out.empty_kv(
                tag,
                &[("grantedEffect", ge.as_str()), ("index", ib.fmt_u32(idx))],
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
        for (ge, map) in lookup {
            out.start_kv(tag, &[("grantedEffect", ge.as_str())])?;
            for (&skill_idx, &stat_idx) in map {
                let mut map_el = BytesStart::new("MinionSkillIndexMap");
                map_el.push_attribute(("skillIndex", ib.fmt_u32(skill_idx)));
                map_el.push_attribute(("statSetIndex", ib.fmt_u32(stat_idx)));
                out.empty(map_el)?;
            }
            out.end(tag)?;
        }
    }
    out.end("Gem")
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

    for (k, v) in &spec.config {
        map.insert(k.as_str(), EffectiveConfigVal::from_config_value(v));
    }

    if apply_uptime_claims {
        for claim in &spec.uptime_claims {
            let var = claim.var.as_str();
            if !var.starts_with("Flask ") && !var.starts_with("Charm ") {
                map.insert(var, EffectiveConfigVal::from_config_value(&claim.value));
            }
        }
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
        let mut close_section = false;
        {
            let event = reader.read_event_into(&mut buf);
            match &event {
                Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                    let is_empty = matches!(event, Ok(Event::Empty(_)));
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
                            let slash = if is_empty { "/" } else { "" };
                            return Err(BuildSpecError::InvalidXml(format!(
                                "expected <PathOfBuilding2> root element, found <{other}{slash}>"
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
                            if let Some(v) = attr_parse::<usize>(e, &reader, "activeSpec")? {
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
                            Section::SpecAttributeOverride
                        }
                        (Some(Section::SpecAttributeOverride), "other") => {
                            if let Some(spec) = cur_spec.as_mut() {
                                apply_attribute_other_attrs(e, &reader, spec)?;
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
                            if let Some(v) = attr_parse::<u32>(e, &reader, "activeSkillSet")? {
                                active_skill_set_id = v;
                            }
                            Section::Skills
                        }
                        (Some(Section::Skills), "SkillSet") => {
                            let id = attr_parse::<u32>(e, &reader, "id")?.unwrap_or(1);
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
                            cur_minion_lookup_ge =
                                attr_non_empty_string(e, &reader, "grantedEffect")?;
                            Section::MinionSkillIndexLookup
                        }
                        (Some(Section::Gem), "MinionSkillIndexLookupCalcs") => {
                            cur_minion_lookup_ge =
                                attr_non_empty_string(e, &reader, "grantedEffect")?;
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
                        (Some(Section::Item), "ModRange") => {
                            if let Some(item) = cur_item.as_mut() {
                                apply_item_mod_range_attrs(e, &reader, item)?;
                            }
                            Section::Ignored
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
                            if let Some(v) = attr_parse::<u32>(e, &reader, "activeConfigSet")? {
                                active_config_set_id = v;
                            }
                            Section::Config
                        }
                        (Some(Section::Config), "ConfigSet") => {
                            let id = attr_parse::<u32>(e, &reader, "id")?.unwrap_or(1);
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
                    close_section = is_empty;
                }
                Ok(Event::Text(e)) => {
                    let target = match stack.last().copied() {
                        Some(Section::Item) => Some((&mut cur_item_text, "item")),
                        Some(Section::CustomModifierBlock) => {
                            Some((&mut cur_custom_mod_text, "custom modifier"))
                        }
                        _ => None,
                    };
                    if let Some((buf_out, kind)) = target {
                        let text = e.unescape().map_err(|err| {
                            BuildSpecError::XmlParse(format!(
                                "failed to unescape {kind} text: {err}"
                            ))
                        })?;
                        buf_out.push_str(&text);
                    }
                }
                Ok(Event::CData(e)) => {
                    let target = match stack.last().copied() {
                        Some(Section::Item) => Some(&mut cur_item_text),
                        Some(Section::CustomModifierBlock) => Some(&mut cur_custom_mod_text),
                        _ => None,
                    };
                    if let Some(buf_out) = target {
                        let text = std::str::from_utf8(e.as_ref()).map_err(|err| {
                            BuildSpecError::XmlParse(format!("invalid UTF-8 in CDATA: {err}"))
                        })?;
                        buf_out.push_str(text);
                    }
                }
                Ok(Event::End(_)) => {
                    close_section = true;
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
        }
        if close_section && let Some(popped) = stack.pop() {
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

    let raw_skills = select_active_set(&mut skill_sets, |s| s.id == active_skill_set_id)
        .map_or(legacy_skills, |s| s.skills);
    let (mut skills, remapped_main_socket_group) =
        filter_generated_skills_remapping_main(raw_skills, build_main_socket_group.max(1));

    let active_item_set = select_active_set(&mut item_sets, |s| s.id == active_item_set_id)
        .unwrap_or(ParsedItemSetXml {
            id: 1,
            weapon_set: items_weapon_set,
            slots: legacy_slots,
            runes: BTreeMap::new(),
        });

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
            mod_ranges: item.mod_ranges,
        });
    }

    let mut slot_item_index: HashMap<(u32, String), usize> = HashMap::new();
    let mut dup_counter = 0usize;
    for slot in active_item_set.slots {
        if slot.item_id == 0 {
            continue;
        }
        if let Some(&idx) = id_to_index.get(&slot.item_id) {
            if items[idx].slot.is_none() {
                slot_item_index.insert((slot.item_id, slot.name.clone()), idx);
                items[idx].slot = Some(slot.name);
                items[idx].active = slot.active;
                items[idx].note = slot.note;
            } else {
                dup_counter += 1;
                let mut cloned = items[idx].clone();
                cloned.key = format!("item-{}-dup-{dup_counter}", slot.item_id);
                let new_idx = items.len();
                slot_item_index.insert((slot.item_id, slot.name.clone()), new_idx);
                cloned.slot = Some(slot.name);
                cloned.active = slot.active;
                cloned.note = slot.note;
                items.push(cloned);
            }
        }
    }

    for group in &mut skills {
        if let Some(ref src) = group.source
            && let Some(rest) = src.strip_prefix("Item:")
            && let Some((id_str, suffix)) = rest.split_once(':')
            && let Ok(old_id) = id_str.parse::<u32>()
        {
            let by_slot = group
                .slot
                .as_deref()
                .and_then(|s| slot_item_index.get(&(old_id, s.to_string())));
            if let Some(&idx) = by_slot.or_else(|| id_to_index.get(&old_id)) {
                let new_id = (idx + 1) as u32;
                if new_id != old_id {
                    group.source = Some(format!("Item:{new_id}:{suffix}"));
                }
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

    let (config, custom_modifier_blocks) =
        select_active_set(&mut config_sets, |s| s.id == active_config_set_id)
            .map_or((legacy_inputs, legacy_custom_mod_blocks), |c| {
                (c.inputs, c.custom_modifier_blocks)
            });

    Ok(BuildSpec {
        meta: MetaSpec::default(),
        character: CharacterSpec {
            class: class_name,
            ascendancy,
            level: build_level.clamp(1, 100),
            main_socket_group: remapped_main_socket_group.max(1),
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
                other: active_spec.other_attrs,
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

fn select_active_set<T>(sets: &mut Vec<T>, matches_id: impl Fn(&T) -> bool) -> Option<T> {
    if sets.is_empty() {
        return None;
    }
    let pos = sets.iter().position(matches_id).unwrap_or(0);
    Some(sets.swap_remove(pos))
}
