use std::collections::{BTreeMap, BTreeSet};

use crate::buildspec::{BuildSpec, ItemSpec, SkillGroup, lookup_ascendancy, lookup_class};
use crate::copilot::clipboard_filter::extract_item_header_lines;
use crate::tree::PassiveGraph;

use super::snapshot::{
    DiffGemChange, DiffGemEntry, DiffMovedPassiveNode, DiffPassiveNode, GemDiffSummary,
    ItemSlotDiff, PassiveTreeDiff, SlotDiffKind,
};

/// Diff passive tree allocations between two [`BuildSpec`]s, resolving node names via
/// [`PassiveGraph`] (honoring class/ascendancy `overridePairs`) and stripping implied start nodes.
pub fn diff_passive_trees(
    graph: &PassiveGraph,
    from: &BuildSpec,
    to: &BuildSpec,
) -> PassiveTreeDiff {
    let from_map = collect_non_start_allocations(graph, from);
    let to_map = collect_non_start_allocations(graph, to);
    let from_attr = build_attr_choice_map(from);
    let to_attr = build_attr_choice_map(to);

    let to_class = to.character.class.as_str();
    let to_asc =
        (!to.character.ascendancy.trim().is_empty()).then_some(to.character.ascendancy.as_str());
    let from_class = from.character.class.as_str();
    let from_asc = (!from.character.ascendancy.trim().is_empty())
        .then_some(from.character.ascendancy.as_str());

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut moved = Vec::new();

    for (&nid, &to_mode) in &to_map {
        let to_choice = to_attr.get(&nid).cloned();
        if let Some(&from_mode) = from_map.get(&nid) {
            let from_choice = from_attr.get(&nid).cloned();
            if from_mode != to_mode || from_choice != to_choice {
                let name = graph
                    .resolve_node_ref(nid, Some(to_class), to_asc)
                    .map(|n| n.name.clone())
                    .unwrap_or_else(|| format!("Node {nid}"));
                moved.push(DiffMovedPassiveNode {
                    id: nid,
                    name,
                    from_alloc_mode: from_mode,
                    to_alloc_mode: to_mode,
                    from_attribute_choice: from_choice,
                    to_attribute_choice: to_choice,
                });
            }
        } else {
            added.push(build_diff_passive_node(
                graph, nid, to_mode, to_class, to_asc, to_choice,
            ));
        }
    }

    for (&nid, &from_mode) in &from_map {
        if !to_map.contains_key(&nid) {
            removed.push(build_diff_passive_node(
                graph,
                nid,
                from_mode,
                from_class,
                from_asc,
                from_attr.get(&nid).cloned(),
            ));
        }
    }

    PassiveTreeDiff {
        from_count: from_map.len(),
        to_count: to_map.len(),
        added,
        removed,
        moved,
    }
}

fn collect_non_start_allocations(graph: &PassiveGraph, spec: &BuildSpec) -> BTreeMap<u32, u8> {
    let cls = &spec.character.class;
    let class_start = graph
        .class(cls)
        .map(|c| c.start_node_id)
        .or_else(|| lookup_class(cls).map(|c| c.start_node_id));
    let asc = spec.character.ascendancy.trim();
    let asc_start = (!asc.is_empty())
        .then(|| {
            graph
                .ascendancy(asc)
                .map(|a| a.start_node_id)
                .or_else(|| lookup_ascendancy(asc).map(|a| a.start_node_id))
        })
        .flatten();
    let mut out = BTreeMap::new();
    for (mode, list) in [
        (0u8, &spec.tree.nodes),
        (1u8, &spec.tree.weapon_set_1),
        (2u8, &spec.tree.weapon_set_2),
        (3u8, &spec.tree.weapon_set_3),
    ] {
        for &nid in list {
            if Some(nid) != class_start
                && Some(nid) != asc_start
                && !graph.node(nid).is_some_and(|n| n.is_start_node())
            {
                out.insert(nid, mode);
            }
        }
    }
    out
}

fn build_attr_choice_map(spec: &BuildSpec) -> BTreeMap<u32, String> {
    let mut map = BTreeMap::new();
    for (label, list) in [
        ("Str", &spec.tree.attributes.str),
        ("Dex", &spec.tree.attributes.dex),
        ("Int", &spec.tree.attributes.int),
    ] {
        for &nid in list {
            map.insert(nid, label.to_string());
        }
    }
    for (&nid, label) in &spec.tree.attributes.other {
        map.insert(nid, label.clone());
    }
    for (&nid, &eff_id) in &spec.tree.variants {
        map.entry(nid)
            .or_insert_with(|| format!("variant:{eff_id}"));
    }
    map
}

fn build_diff_passive_node(
    graph: &PassiveGraph,
    node_id: u32,
    alloc_mode: u8,
    class_name: &str,
    asc_id: Option<&str>,
    attribute_choice: Option<String>,
) -> DiffPassiveNode {
    let resolved = graph.resolve_node_ref(node_id, Some(class_name), asc_id);
    let name = resolved
        .as_ref()
        .map(|n| n.name.clone())
        .unwrap_or_else(|| format!("Node {node_id}"));
    DiffPassiveNode {
        id: node_id,
        name,
        alloc_mode,
        ascendancy_id: resolved.and_then(|n| n.ascendancy_id.clone()),
        attribute_choice,
    }
}

pub(super) fn diff_skill_groups(
    from_groups: &[SkillGroup],
    to_groups: &[SkillGroup],
) -> GemDiffSummary {
    let from_entries = flatten_gems(from_groups);
    let to_entries = flatten_gems(to_groups);
    let mut matched_from = vec![false; from_entries.len()];
    let mut matched_to = vec![false; to_entries.len()];
    let mut changed = Vec::new();

    for pass in 0u8..3 {
        for (ti, to_gem) in to_entries.iter().enumerate() {
            if matched_to[ti] {
                continue;
            }
            if let Some((fi, from_gem)) = from_entries.iter().enumerate().find(|(fi, fg)| {
                !matched_from[*fi]
                    && fg.gem_id == to_gem.gem_id
                    && match pass {
                        0 => {
                            fg.group_index == to_gem.group_index
                                && fg.group_label == to_gem.group_label
                        }
                        1 => fg.group_label == to_gem.group_label,
                        _ => true,
                    }
            }) {
                matched_from[fi] = true;
                matched_to[ti] = true;
                record_gem_change(from_gem, to_gem, &mut changed);
            }
        }
    }

    let added = to_entries
        .into_iter()
        .enumerate()
        .filter_map(|(ti, g)| (!matched_to[ti]).then_some(g))
        .collect();
    let removed = from_entries
        .into_iter()
        .enumerate()
        .filter_map(|(fi, g)| (!matched_from[fi]).then_some(g))
        .collect();

    GemDiffSummary {
        added,
        removed,
        changed,
    }
}

fn flatten_gems(groups: &[SkillGroup]) -> Vec<DiffGemEntry> {
    let mut out = Vec::new();
    for (g_idx, grp) in groups.iter().enumerate() {
        let group_label = grp
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        for gem in &grp.gems {
            let gem_id = if !gem.id.trim().is_empty() {
                gem.id.trim().to_string()
            } else if let Some(sid) = gem
                .skill_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                sid.to_string()
            } else {
                gem.name_spec.clone().unwrap_or_default()
            };
            out.push(DiffGemEntry {
                group_index: g_idx + 1,
                group_label: group_label.clone(),
                gem_id,
                skill_id: gem.skill_id.clone(),
                level: gem.level,
                quality: gem.quality,
                enabled: gem.enabled && grp.enabled,
            });
        }
    }
    out
}

fn record_gem_change(from: &DiffGemEntry, to: &DiffGemEntry, out: &mut Vec<DiffGemChange>) {
    if from.level != to.level || from.quality != to.quality || from.enabled != to.enabled {
        out.push(DiffGemChange {
            group_label: to.group_label.clone().or_else(|| from.group_label.clone()),
            gem_id: to.gem_id.clone(),
            from_level: from.level,
            to_level: to.level,
            from_quality: from.quality,
            to_quality: to.quality,
            from_enabled: from.enabled,
            to_enabled: to.enabled,
        });
    }
}

pub(super) fn diff_item_slots(from: &BuildSpec, to: &BuildSpec) -> Vec<ItemSlotDiff> {
    let from_slots = collect_slot_items(from);
    let to_slots = collect_slot_items(to);
    let all_slots: BTreeSet<&str> = from_slots
        .keys()
        .chain(to_slots.keys())
        .map(String::as_str)
        .collect();
    let mut diffs = Vec::new();
    for slot in all_slots {
        let entry = match (from_slots.get(slot), to_slots.get(slot)) {
            (None, Some((to_l, _))) => Some((SlotDiffKind::Added, None, Some(to_l.clone()))),
            (Some((from_l, _)), None) => Some((SlotDiffKind::Removed, Some(from_l.clone()), None)),
            (Some((from_l, fn_)), Some((to_l, tn))) if fn_ != tn => Some((
                SlotDiffKind::Changed,
                Some(from_l.clone()),
                Some(to_l.clone()),
            )),
            _ => None,
        };
        if let Some((kind, from_item, to_item)) = entry {
            diffs.push(ItemSlotDiff {
                slot: slot.to_string(),
                kind,
                from_item,
                to_item,
            });
        }
    }
    diffs
}

fn collect_slot_items(spec: &BuildSpec) -> BTreeMap<String, (String, String)> {
    let mut slots = BTreeMap::new();
    let mut by_key = BTreeMap::new();
    let mut record = |slot: String, item: &ItemSpec| {
        let mut norm = normalize_item_raw_for_diff(&item.raw);
        if item.active {
            norm.push_str("\n#active=true");
        }
        if let Some(v) = item.variant {
            norm.push_str(&format!("\n#variant={v}"));
        }
        slots.insert(slot, (item_display_label(&item.raw, &item.key), norm));
    };
    for item in &spec.items {
        by_key.insert(item.key.as_str(), item);
        if let Some(slot) = item
            .slot
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            record(slot.to_string(), item);
        }
    }
    for (&node_id, item_key) in &spec.tree.jewels {
        if let Some(item) = by_key.get(item_key.as_str()) {
            record(format!("Jewel {node_id}"), item);
        }
    }
    for (rune_slot, rune_name) in &spec.runes {
        let trimmed = rune_name.trim();
        if !trimmed.is_empty() {
            slots.insert(
                rune_slot.clone(),
                (trimmed.to_string(), format!("rune:{trimmed}")),
            );
        }
    }
    slots
}

fn item_display_label(raw: &str, fallback_key: &str) -> String {
    let (_rarity, lines) = extract_item_header_lines(raw);
    if lines.is_empty() {
        fallback_key.to_string()
    } else {
        lines.join(" — ")
    }
}

fn normalize_item_raw_for_diff(raw: &str) -> String {
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
