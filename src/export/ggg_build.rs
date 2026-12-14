use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, GemSpec, ItemSpec, lookup_ascendancy, lookup_class};
use crate::guardrails::types::parse_charm_slot_index;
use crate::tree::PassiveGraph;

pub use super::ggg_item_text::format_item_additional_text;
use super::ggg_item_text::{format_parsed_item_additional_text, parse_item_text};
pub use crate::db::{ExportIndex, GemDbRecord, InventorySlotMapping, PassiveDbRecord};

/// Top-level GGG PoE 2 `.build` v1 JSON document (§2.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passives: Option<Vec<BuildPassiveEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<BuildSkillEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_slots: Option<Vec<BuildInventorySlot>>,
}

/// Passive entry in `.build` `passives`: either a bare string ID or a full [`BuildPassive`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BuildPassiveEntry {
    Id(String),
    Object(BuildPassive),
}

impl BuildPassiveEntry {
    pub fn id(&self) -> &str {
        match self {
            Self::Id(id) => id,
            Self::Object(obj) => &obj.id,
        }
    }

    pub fn weapon_set(&self) -> u8 {
        match self {
            Self::Id(_) => 0,
            Self::Object(obj) => obj.weapon_set.unwrap_or(0),
        }
    }

    pub fn additional_text(&self) -> Option<&str> {
        match self {
            Self::Id(_) => None,
            Self::Object(obj) => obj.additional_text.as_deref(),
        }
    }

    pub fn level_interval(&self) -> Option<[u8; 2]> {
        match self {
            Self::Id(_) => None,
            Self::Object(obj) => obj.level_interval,
        }
    }

    pub fn as_object(&self) -> Option<&BuildPassive> {
        match self {
            Self::Id(_) => None,
            Self::Object(obj) => Some(obj),
        }
    }
}

/// Structured passive allocation entry (`BuildPassive`, §2.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildPassive {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_interval: Option<[u8; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_set: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_text: Option<String>,
}

/// Skill entry in `.build` `skills`: either a bare gem `gameId` or a full [`BuildSkill`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BuildSkillEntry {
    Id(String),
    Object(BuildSkill),
}

impl BuildSkillEntry {
    pub fn id(&self) -> &str {
        match self {
            Self::Id(id) => id,
            Self::Object(obj) => &obj.id,
        }
    }

    pub fn support_ids(&self) -> Vec<&str> {
        match self {
            Self::Id(_) => Vec::new(),
            Self::Object(obj) => obj
                .support_skills
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(BuildSupportEntry::id)
                .collect(),
        }
    }

    pub fn as_object(&self) -> Option<&BuildSkill> {
        match self {
            Self::Id(_) => None,
            Self::Object(obj) => Some(obj),
        }
    }
}

/// Structured active skill entry (`BuildSkill`, §2.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildSkill {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_interval: Option<[u8; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support_skills: Option<Vec<BuildSupportEntry>>,
}

/// Support gem entry in `BuildSkill.support_skills`: either a bare `gameId` or [`BuildSupport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BuildSupportEntry {
    Id(String),
    Object(BuildSupport),
}

impl BuildSupportEntry {
    pub fn id(&self) -> &str {
        match self {
            Self::Id(id) => id,
            Self::Object(obj) => &obj.id,
        }
    }

    pub fn additional_text(&self) -> Option<&str> {
        match self {
            Self::Id(_) => None,
            Self::Object(obj) => obj.additional_text.as_deref(),
        }
    }
}

/// Structured support gem entry (`BuildSupport`, §2.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildSupport {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_interval: Option<[u8; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_text: Option<String>,
}

/// Inventory slot hint entry (`BuildInventorySlot`, §2.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildInventorySlot {
    pub inventory_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_x: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_y: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_interval: Option<[u8; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unique_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_text: Option<String>,
}

/// Strictly parses and validates a GGG `.build` v1 JSON document against §2.6 constraints.
pub fn validate_ggg_build_json(raw_json: &str) -> Result<Build> {
    let parsed: Build = serde_json::from_str(raw_json)
        .context("failed strict GGG .build v1 schema deserialization")?;
    validate_ggg_build(&parsed)?;
    Ok(parsed)
}

fn validate_level_interval(label: &str, id: &str, interval: Option<[u8; 2]>) -> Result<()> {
    if let Some([lo, hi]) = interval
        && (lo > hi || hi > 100)
    {
        bail!("{label} (`{id}`) has invalid level_interval [{lo}, {hi}]");
    }
    Ok(())
}

/// Validates domain invariants on a [`Build`] document per §2.6:
/// - non-empty `name`
/// - `weapon_set` strictly within `0..=2`
/// - `level_interval` `[lo, hi]` with `lo <= hi <= 100`
/// - non-empty IDs for every passive, skill, support, and inventory slot.
pub fn validate_ggg_build(build: &Build) -> Result<()> {
    if build.name.trim().is_empty() {
        bail!("GGG .build `name` must not be empty");
    }

    if let Some(passives) = &build.passives {
        for (idx, entry) in passives.iter().enumerate() {
            if entry.id().trim().is_empty() {
                bail!("passives[{idx}] has an empty `id`");
            }
            if let Some(obj) = entry.as_object() {
                if let Some(ws) = obj.weapon_set
                    && ws > 2
                {
                    bail!(
                        "passives[{idx}] (`{}`) has weapon_set={ws}, outside GGG .build v1 range 0..=2",
                        obj.id
                    );
                }
                validate_level_interval(&format!("passives[{idx}]"), &obj.id, obj.level_interval)?;
            }
        }
    }

    if let Some(skills) = &build.skills {
        for (idx, entry) in skills.iter().enumerate() {
            if entry.id().trim().is_empty() {
                bail!("skills[{idx}] has an empty `id`");
            }
            if let Some(obj) = entry.as_object() {
                validate_level_interval(&format!("skills[{idx}]"), &obj.id, obj.level_interval)?;
                if let Some(supports) = &obj.support_skills {
                    for (sidx, sup) in supports.iter().enumerate() {
                        if sup.id().trim().is_empty() {
                            bail!("skills[{idx}].support_skills[{sidx}] has an empty `id`");
                        }
                        if let BuildSupportEntry::Object(sobj) = sup {
                            validate_level_interval(
                                &format!("skills[{idx}].support_skills[{sidx}]"),
                                &sobj.id,
                                sobj.level_interval,
                            )?;
                        }
                    }
                }
            }
        }
    }

    if let Some(slots) = &build.inventory_slots {
        for (idx, slot) in slots.iter().enumerate() {
            if slot.inventory_id.trim().is_empty() {
                bail!("inventory_slots[{idx}] has an empty `inventory_id`");
            }
            validate_level_interval(
                &format!("inventory_slots[{idx}]"),
                &slot.inventory_id,
                slot.level_interval,
            )?;
        }
    }

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExportWarningCode {
    MetaGemUnsupported,
    WeaponSet3Passive,
    CharmBeyondMappedSlots,
    UnknownPassiveId,
    UnknownAscendancyId,
    UnknownGemId,
    UnknownInventorySlot,
    UnknownItemBase,
    UnknownUniqueItem,
    UnknownVariantEffect,
    UnknownJewelItem,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportWarning {
    pub code: ExportWarningCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_name: Option<String>,
    /// True when the item/node/gem was omitted from the `.build` file to keep it valid under §2.6.
    pub dropped: bool,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct SerializeBuildOptions {
    /// Override `.build` `name` field (defaults to `spec.meta.slug` or `"Unnamed Build"`).
    pub name: Option<String>,
    /// Optional `link` field (§2.6 `?link`).
    pub link: Option<String>,
    /// Optional milestone label attached to emitted warnings.
    pub milestone_label: Option<String>,
    /// Optional uniform `level_interval` applied to entries (None for per-milestone files).
    pub level_interval: Option<[u8; 2]>,
    /// Whether to include implied class & ascendancy start nodes (default `true`, matching PoB2).
    pub include_start_nodes: bool,
}

impl SerializeBuildOptions {
    pub fn for_milestone(name: String, milestone_label: Option<String>) -> Self {
        Self {
            name: Some(name),
            link: None,
            milestone_label,
            level_interval: None,
            include_start_nodes: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SerializedGggBuild {
    pub build: Build,
    pub json: String,
    pub warnings: Vec<ExportWarning>,
}

fn trim_non_empty(opt: Option<&str>) -> Option<String> {
    opt.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

/// Build and validate a strict GGG `.build` v1 [`Build`] document without formatting JSON.
pub fn build_ggg_build(
    spec: &BuildSpec,
    graph: &PassiveGraph,
    index: &ExportIndex,
    opts: &SerializeBuildOptions,
) -> Result<(Build, Vec<ExportWarning>)> {
    let mut warnings = Vec::new();
    let milestone_label = opts.milestone_label.clone();

    let name = trim_non_empty(opts.name.as_deref())
        .or_else(|| trim_non_empty(Some(spec.meta.slug.as_str())))
        .unwrap_or_else(|| "Unnamed Build".to_string());
    let author = trim_non_empty(spec.meta.author.as_deref());
    let description = trim_non_empty(spec.meta.description.as_deref());
    let link = trim_non_empty(opts.link.as_deref());

    let ascendancy = if spec.character.ascendancy.trim().is_empty() {
        None
    } else {
        let asc_id = spec.character.ascendancy.trim();
        if index.ascendancies.contains_key(asc_id) {
            Some(asc_id.to_string())
        } else {
            warnings.push(ExportWarning {
                code: ExportWarningCode::UnknownAscendancyId,
                milestone: milestone_label.clone(),
                entity_id: Some(asc_id.to_string()),
                entity_name: None,
                dropped: true,
                message: format!(
                    "ascendancy `{asc_id}` was not found in data/poe2.db; omitted `ascendancy` field from .build"
                ),
            });
            None
        }
    };

    let items_by_key: HashMap<&str, &ItemSpec> =
        spec.items.iter().map(|it| (it.key.as_str(), it)).collect();

    let passives = build_passives(
        spec,
        graph,
        index,
        ascendancy.as_deref(),
        &items_by_key,
        opts,
        &mut warnings,
    );
    let skills = build_skills(spec, index, opts, &mut warnings);
    let inventory_slots = build_inventory_slots(spec, index, opts, &mut warnings);

    let build = Build {
        name,
        author,
        link,
        description,
        ascendancy,
        passives: Some(passives),
        skills: Some(skills),
        inventory_slots: Some(inventory_slots),
    };

    validate_ggg_build(&build)?;
    Ok((build, warnings))
}

/// Serialize a [`BuildSpec`] directly into a strict GGG `.build` v1 document (§2.6, §6.7).
pub fn serialize_ggg_build(
    spec: &BuildSpec,
    graph: &PassiveGraph,
    index: &ExportIndex,
    opts: &SerializeBuildOptions,
) -> Result<SerializedGggBuild> {
    let (build, warnings) = build_ggg_build(spec, graph, index, opts)?;
    let json =
        serde_json::to_string_pretty(&build).context("failed to serialize GGG .build JSON")?;

    Ok(SerializedGggBuild {
        build,
        json,
        warnings,
    })
}

fn build_passives(
    spec: &BuildSpec,
    graph: &PassiveGraph,
    index: &ExportIndex,
    valid_ascendancy: Option<&str>,
    items_by_key: &HashMap<&str, &ItemSpec>,
    opts: &SerializeBuildOptions,
    warnings: &mut Vec<ExportWarning>,
) -> Vec<BuildPassiveEntry> {
    let milestone_label = opts.milestone_label.clone();

    let mut attr_choice_by_node: HashMap<u32, &'static str> = HashMap::new();
    for &nid in &spec.tree.attributes.str {
        attr_choice_by_node.insert(nid, "Strength");
    }
    for &nid in &spec.tree.attributes.dex {
        attr_choice_by_node.insert(nid, "Dexterity");
    }
    for &nid in &spec.tree.attributes.int {
        attr_choice_by_node.insert(nid, "Intelligence");
    }

    let mut alloc_ws: BTreeMap<u32, u8> = BTreeMap::new();

    if opts.include_start_nodes {
        let class_start = graph
            .class(&spec.character.class)
            .map(|c| c.start_node_id)
            .or_else(|| lookup_class(&spec.character.class).map(|c| c.start_node_id));
        if let Some(start_id) = class_start {
            alloc_ws.insert(start_id, 0);
        }

        if let Some(asc_id) = valid_ascendancy {
            let asc_start = graph
                .ascendancy(asc_id)
                .map(|a| a.start_node_id)
                .or_else(|| lookup_ascendancy(asc_id).map(|a| a.start_node_id));
            if let Some(start_id) = asc_start {
                alloc_ws.insert(start_id, 0);
            }
        }
    }

    for (ws, list) in [
        (0u8, &spec.tree.nodes),
        (1u8, &spec.tree.weapon_set_1),
        (2u8, &spec.tree.weapon_set_2),
    ] {
        for &nid in list {
            alloc_ws.entry(nid).or_insert(ws);
        }
    }

    let mut seen_ws3 = BTreeSet::new();
    for &nid in &spec.tree.weapon_set_3 {
        if !seen_ws3.insert(nid) {
            continue;
        }
        if let Some(rec) = index.passives.get(&nid) {
            warnings.push(ExportWarning {
                code: ExportWarningCode::WeaponSet3Passive,
                milestone: milestone_label.clone(),
                entity_id: Some(rec.string_id.clone()),
                entity_name: Some(rec.name.clone()),
                dropped: true,
                message: format!(
                    "passive node {nid} (`{}`, '{}') is allocated in Weapon Set 3, which GGG .build v1 (`weapon_set` 0..=2) cannot represent; omitted from .build",
                    rec.string_id, rec.name
                ),
            });
        } else {
            warnings.push(ExportWarning {
                code: ExportWarningCode::UnknownPassiveId,
                milestone: milestone_label.clone(),
                entity_id: Some(nid.to_string()),
                entity_name: None,
                dropped: true,
                message: format!(
                    "Weapon Set 3 passive node {nid} was not found in data/poe2.db; omitted from .build"
                ),
            });
            warnings.push(ExportWarning {
                code: ExportWarningCode::WeaponSet3Passive,
                milestone: milestone_label.clone(),
                entity_id: Some(nid.to_string()),
                entity_name: None,
                dropped: true,
                message: format!(
                    "passive node {nid} is allocated in Weapon Set 3, which GGG .build v1 (`weapon_set` 0..=2) cannot represent; omitted from .build"
                ),
            });
        }
    }

    let mut out: Vec<BuildPassive> = Vec::with_capacity(alloc_ws.len());
    for (nid, ws) in alloc_ws {
        let Some(rec) = index.passives.get(&nid) else {
            warnings.push(ExportWarning {
                code: ExportWarningCode::UnknownPassiveId,
                milestone: milestone_label.clone(),
                entity_id: Some(nid.to_string()),
                entity_name: None,
                dropped: true,
                message: format!(
                    "passive node {nid} was not found in data/poe2.db; omitted from .build"
                ),
            });
            continue;
        };

        let mut note_parts: Vec<String> = Vec::new();

        if let Some(&attr_name) = attr_choice_by_node.get(&nid) {
            note_parts.push(format!("Attribute: <b>{{{attr_name}}}"));
        }

        if let Some(&effect_id) = spec.tree.variants.get(&nid) {
            let resolved =
                graph.resolve_node(nid, Some(spec.character.class.as_str()), valid_ascendancy);
            if let Some(eff) = resolved.as_ref().and_then(|n| n.variant_effect(effect_id)) {
                let mut lines = vec![format!("Variant: <b>{{{}}}", strip_braces(&eff.name))];
                for st in &eff.clean_stats {
                    for sub in st.lines() {
                        let cleaned = strip_braces(sub.trim());
                        if !cleaned.is_empty() {
                            lines.push(format!("<i>{{{cleaned}}}"));
                        }
                    }
                }
                note_parts.push(lines.join("\n"));
            } else {
                warnings.push(ExportWarning {
                    code: ExportWarningCode::UnknownVariantEffect,
                    milestone: milestone_label.clone(),
                    entity_id: Some(format!("{nid}:{effect_id}")),
                    entity_name: Some(rec.name.clone()),
                    dropped: false,
                    message: format!(
                        "variant effect {effect_id} on passive node {nid} (`{}`) was not found in skilltree data",
                        rec.string_id
                    ),
                });
                note_parts.push(format!("Variant: <b>{{Effect {effect_id}}}"));
            }
        }

        if let Some(item_key) = spec.tree.jewels.get(&nid) {
            if let Some(item) = items_by_key.get(item_key.as_str()) {
                let jewel_text = format_item_additional_text(item, &[]);
                note_parts.push(format!("<b>{{Jewel:}}\n{jewel_text}"));
            } else {
                warnings.push(ExportWarning {
                    code: ExportWarningCode::UnknownJewelItem,
                    milestone: milestone_label.clone(),
                    entity_id: Some(item_key.clone()),
                    entity_name: Some(rec.name.clone()),
                    dropped: false,
                    message: format!(
                        "jewel socket {nid} (`{}`) references item key `{item_key}` which is missing from BuildSpec.items",
                        rec.string_id
                    ),
                });
            }
        }

        let additional_text = if note_parts.is_empty() {
            None
        } else {
            Some(note_parts.join("\n"))
        };

        out.push(BuildPassive {
            id: rec.string_id.clone(),
            level_interval: opts.level_interval,
            weapon_set: Some(ws),
            additional_text,
        });
    }

    out.sort_by(|a, b| {
        a.id.cmp(&b.id)
            .then_with(|| a.weapon_set.cmp(&b.weapon_set))
    });
    out.into_iter().map(BuildPassiveEntry::Object).collect()
}

fn build_skills(
    spec: &BuildSpec,
    index: &ExportIndex,
    opts: &SerializeBuildOptions,
    warnings: &mut Vec<ExportWarning>,
) -> Vec<BuildSkillEntry> {
    let milestone_label = opts.milestone_label.clone();
    let mut out = Vec::new();

    for (group_idx, group) in spec.skills.iter().enumerate() {
        if !group.enabled || group.gems.is_empty() {
            continue;
        }
        let group_label = group
            .label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("group #{}", group_idx + 1));

        let mut active_candidates: Vec<Option<(&GemSpec, &GemDbRecord)>> = Vec::new();
        let mut support_candidates: Vec<(&GemSpec, &GemDbRecord)> = Vec::new();
        let mut unknown_active_present = false;

        for gem in &group.gems {
            if !gem.enabled {
                continue;
            }
            let resolved_rec = if !gem.id.trim().is_empty() {
                index.resolve_gem(gem.id.trim())
            } else {
                gem.skill_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .and_then(|sid| index.resolve_gem(sid))
            };
            let Some(rec) = resolved_rec else {
                if gem.id.trim().is_empty()
                    && gem
                        .skill_id
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                {
                    continue;
                }
                warnings.push(ExportWarning {
                    code: ExportWarningCode::UnknownGemId,
                    milestone: milestone_label.clone(),
                    entity_id: Some(gem.id.clone()),
                    entity_name: None,
                    dropped: true,
                    message: format!(
                        "gem `{}` in skill group '{group_label}' was not found in data/poe2.db; omitted from .build",
                        gem.id
                    ),
                });
                if !looks_like_support_gem_spec(gem) {
                    active_candidates.push(None);
                    unknown_active_present = true;
                }
                continue;
            };

            if rec.is_support {
                if rec.is_meta {
                    warnings.push(ExportWarning {
                        code: ExportWarningCode::MetaGemUnsupported,
                        milestone: milestone_label.clone(),
                        entity_id: Some(rec.id.clone()),
                        entity_name: Some(rec.name.clone()),
                        dropped: true,
                        message: format!(
                            "Meta support gem `{}` ('{}') in skill group '{group_label}' is not supported by GGG .build v1; omitted",
                            rec.id, rec.name
                        ),
                    });
                    continue;
                }
                support_candidates.push((gem, rec));
            } else {
                active_candidates.push(Some((gem, rec)));
            }
        }

        if !active_candidates.iter().any(Option::is_some) {
            continue;
        }

        let active_idx = (group.main_active_skill.saturating_sub(1)) as usize;
        let selected_slot = if active_idx < active_candidates.len() {
            active_candidates[active_idx]
        } else {
            active_candidates.iter().flatten().copied().next()
        };

        let Some((primary_gem, primary_rec)) = selected_slot else {
            if unknown_active_present {
                for (_, sibling_rec) in active_candidates.iter().flatten() {
                    warnings.push(ExportWarning {
                        code: ExportWarningCode::UnknownGemId,
                        milestone: milestone_label.clone(),
                        entity_id: Some(sibling_rec.id.clone()),
                        entity_name: Some(sibling_rec.name.clone()),
                        dropped: true,
                        message: format!(
                            "sibling active gem `{}` ('{}') in skill group '{group_label}' was dropped because primary active gem slot (main_active_skill={}) is unknown",
                            sibling_rec.id, sibling_rec.name, group.main_active_skill
                        ),
                    });
                }
            }
            continue;
        };

        for &(_gem, rec) in active_candidates.iter().flatten() {
            if rec.is_meta {
                warnings.push(ExportWarning {
                    code: ExportWarningCode::MetaGemUnsupported,
                    milestone: milestone_label.clone(),
                    entity_id: Some(rec.id.clone()),
                    entity_name: Some(rec.name.clone()),
                    dropped: true,
                    message: format!(
                        "Meta gem `{}` ('{}') in skill group '{group_label}' is not supported by GGG .build v1; omitted from .build",
                        rec.id, rec.name
                    ),
                });
            }
        }

        if primary_rec.is_meta {
            for &(_gem, sibling_rec) in active_candidates.iter().flatten() {
                if !sibling_rec.is_meta {
                    warnings.push(ExportWarning {
                        code: ExportWarningCode::MetaGemUnsupported,
                        milestone: milestone_label.clone(),
                        entity_id: Some(sibling_rec.id.clone()),
                        entity_name: Some(sibling_rec.name.clone()),
                        dropped: true,
                        message: format!(
                            "sibling active gem `{}` ('{}') in Meta skill group '{group_label}' (primary `{}` '{}') was dropped because GGG .build v1 does not support Meta-gem groups",
                            sibling_rec.id, sibling_rec.name, primary_rec.id, primary_rec.name
                        ),
                    });
                }
            }
            continue;
        }

        let active_text = format_gem_additional_text(primary_gem, false);

        let mut supports: Vec<BuildSupportEntry> = Vec::with_capacity(support_candidates.len());
        for (sup_gem, sup_rec) in support_candidates {
            let sup_text = format_gem_additional_text(sup_gem, true);
            if sup_text.is_some() || opts.level_interval.is_some() {
                supports.push(BuildSupportEntry::Object(BuildSupport {
                    id: sup_rec.id.clone(),
                    level_interval: opts.level_interval,
                    additional_text: sup_text,
                }));
            } else {
                supports.push(BuildSupportEntry::Id(sup_rec.id.clone()));
            }
        }

        out.push(BuildSkillEntry::Object(BuildSkill {
            id: primary_rec.id.clone(),
            level_interval: opts.level_interval,
            additional_text: active_text,
            support_skills: if supports.is_empty() {
                None
            } else {
                Some(supports)
            },
        }));
    }

    out
}

/// Mirror `BuildExportPoE2.lua:101-116` gem additional_text convention, preserving valid
/// PoE 2 markup tags in user notes while stripping stray braces (`L4`).
fn format_gem_additional_text(gem: &GemSpec, is_support: bool) -> Option<String> {
    if let Some(note) = gem.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let sanitized = sanitize_note_preserving_markup(note);
        if !sanitized.is_empty() {
            return Some(sanitized);
        }
    }
    if gem.level == 0 {
        return None;
    }
    if is_support && gem.level == 1 && gem.quality == 0 {
        return None;
    }
    if gem.quality > 0 {
        Some(format!("Level {}, {}% Quality", gem.level, gem.quality))
    } else {
        Some(format!("Level {}", gem.level))
    }
}

fn build_inventory_slots(
    spec: &BuildSpec,
    index: &ExportIndex,
    opts: &SerializeBuildOptions,
    warnings: &mut Vec<ExportWarning>,
) -> Vec<BuildInventorySlot> {
    let milestone_label = opts.milestone_label.clone();

    let socketed_jewel_keys: HashSet<&str> =
        spec.tree.jewels.values().map(String::as_str).collect();

    let mut runes_by_slot: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (rune_slot_key, rune_name) in &spec.runes {
        let trimmed_name = rune_name.trim();
        if trimmed_name.is_empty() {
            continue;
        }
        if let Some(slot_prefix) = rune_slot_key.split(" Rune").next() {
            runes_by_slot
                .entry(slot_prefix.trim().to_ascii_lowercase())
                .or_default()
                .push(trimmed_name.to_string());
        }
    }

    let mut socketed_item_jewels: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut embedded_jewel_keys: HashSet<&str> = HashSet::new();
    for item in &spec.items {
        if let Some(slot_name) = item.slot.as_deref().map(str::trim)
            && index.resolve_inventory_slot(slot_name).is_none()
            && let Some((parent_raw, _)) =
                slot_name.to_ascii_lowercase().rsplit_once(" jewel socket ")
            && index.resolve_inventory_slot(parent_raw.trim()).is_some()
        {
            socketed_item_jewels
                .entry(parent_raw.trim().to_string())
                .or_default()
                .push(format_item_additional_text(item, &[]));
            embedded_jewel_keys.insert(item.key.as_str());
        }
    }

    let mut out = Vec::new();
    for item in &spec.items {
        if socketed_jewel_keys.contains(item.key.as_str())
            || embedded_jewel_keys.contains(item.key.as_str())
        {
            continue;
        }
        let Some(slot_name) = item
            .slot
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };

        let Some(mapping) = index.resolve_inventory_slot(slot_name) else {
            if parse_charm_slot_index(slot_name).is_some()
                || slot_name.to_ascii_lowercase().contains("charm")
            {
                warnings.push(ExportWarning {
                    code: ExportWarningCode::CharmBeyondMappedSlots,
                    milestone: milestone_label.clone(),
                    entity_id: Some(slot_name.to_string()),
                    entity_name: Some(item.key.clone()),
                    dropped: true,
                    message: format!(
                        "charm item '{}' in slot '{slot_name}' exceeds PoB2/GGG mapped charm slots (Charm 1..3 in Data/InventorySlots.lua); omitted from .build",
                        item.key
                    ),
                });
            } else {
                warnings.push(ExportWarning {
                    code: ExportWarningCode::UnknownInventorySlot,
                    milestone: milestone_label.clone(),
                    entity_id: Some(slot_name.to_string()),
                    entity_name: Some(item.key.clone()),
                    dropped: true,
                    message: format!(
                        "inventory slot '{slot_name}' for item '{}' was not found in Data/InventorySlots.lua (data/poe2.db); omitted from .build",
                        item.key
                    ),
                });
            }
            continue;
        };

        let parsed = parse_item_text(&item.raw);
        let unique_name = if matches!(parsed.rarity.as_str(), "UNIQUE" | "RELIC")
            && !parsed.unidentified
        {
            let uname = parsed.title.clone().or_else(|| parsed.base_name.clone());
            if let Some(ref u) = uname
                && !index.has_unique(u)
            {
                warnings.push(ExportWarning {
                    code: ExportWarningCode::UnknownUniqueItem,
                    milestone: milestone_label.clone(),
                    entity_id: Some(u.clone()),
                    entity_name: Some(item.key.clone()),
                    dropped: false,
                    message: format!(
                        "unique item '{u}' (slot '{slot_name}', key '{}') was not found in data/poe2.db",
                        item.key
                    ),
                });
            }
            uname
        } else {
            None
        };

        if let Some(ref base) = parsed.base_name
            && index.resolve_base(&parsed.rarity, base).is_none()
        {
            warnings.push(ExportWarning {
                code: ExportWarningCode::UnknownItemBase,
                milestone: milestone_label.clone(),
                entity_id: Some(base.clone()),
                entity_name: Some(item.key.clone()),
                dropped: false,
                message: format!(
                    "item base '{base}' (slot '{slot_name}', key '{}') was not found in data/poe2.db",
                    item.key
                ),
            });
        }

        let slot_lower = slot_name.to_ascii_lowercase();
        let slot_runes = runes_by_slot
            .get(&slot_lower)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut additional_text = format_parsed_item_additional_text(item, &parsed, slot_runes);
        if let Some(jewels) = socketed_item_jewels.get(&slot_lower) {
            for j in jewels {
                additional_text.push_str("\n<b>{Socketed Jewel:}\n");
                additional_text.push_str(j);
            }
        }

        out.push(BuildInventorySlot {
            inventory_id: mapping.inventory_id.clone(),
            slot_x: Some(mapping.slot_x),
            slot_y: None,
            level_interval: opts.level_interval,
            unique_name,
            additional_text: Some(additional_text),
        });
    }

    out.sort_by(|a, b| {
        a.inventory_id
            .cmp(&b.inventory_id)
            .then_with(|| a.slot_x.cmp(&b.slot_x))
            .then_with(|| a.slot_y.cmp(&b.slot_y))
    });

    out
}

/// Strip stray `{` and `}` characters so mod/note text can never corrupt PoE 2's
/// `<tag>{...}` markup parser (`BuildExportPoE2.lua:185-188`).
pub fn strip_braces(s: &str) -> String {
    s.chars().filter(|&c| c != '{' && c != '}').collect()
}

/// Preserve valid PoE 2 short markup tags (`<b>{...}`, `<i>{...}`, `<red>{...}`,
/// `<rgb(R, G, B)>{...}`) in user-authored `note` fields while stripping stray or unbalanced
/// `{` / `}` characters (`docs/SPEC.md` §2.6, `docs/AUDIT.md` L4).
pub fn sanitize_note_preserving_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut open_tag_brace_positions: Vec<usize> = Vec::new();

    for ch in s.chars() {
        match ch {
            '{' => {
                if ends_with_valid_poe2_markup_tag(&out) {
                    open_tag_brace_positions.push(out.len());
                    out.push('{');
                }
            }
            '}' => {
                if open_tag_brace_positions.pop().is_some() {
                    out.push('}');
                }
            }
            _ => out.push(ch),
        }
    }

    for pos in open_tag_brace_positions.into_iter().rev() {
        out.remove(pos);
    }
    out
}

fn ends_with_valid_poe2_markup_tag(prefix: &str) -> bool {
    if !prefix.ends_with('>') {
        return false;
    }
    let Some(lt_idx) = prefix.rfind('<') else {
        return false;
    };
    let tag = &prefix[lt_idx + 1..prefix.len() - 1];
    is_valid_poe2_markup_tag(tag)
}

fn is_valid_poe2_markup_tag(tag: &str) -> bool {
    let trimmed = tag.trim();
    if trimmed.is_empty() || trimmed != tag {
        return false;
    }
    for (prefix, count) in [("rgb(", 3), ("rgba(", 4)] {
        if let Some(inner) = trimmed
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(')'))
        {
            let nums: Vec<&str> = inner.split(',').collect();
            return nums.len() == count
                && nums
                    .iter()
                    .all(|n| !n.trim().is_empty() && n.trim().chars().all(|c| c.is_ascii_digit()));
        }
    }
    let mut chars = trimmed.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn looks_like_support_gem_spec(gem: &GemSpec) -> bool {
    gem.skill_id.is_none() && gem.id.to_ascii_lowercase().contains("support")
}
