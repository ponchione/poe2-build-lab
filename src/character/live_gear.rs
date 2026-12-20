use std::collections::BTreeSet;

use anyhow::{Result, bail};

use crate::buildspec::{BuildSpec, ItemSpec, MilestoneContext};
use crate::copilot::display_name_from_header;
use crate::pob::ValidSlotsResult;
use crate::tree::{PassiveGraph, validate_tree_inferred};

pub fn parse_jewel_slot_node_id(slot: &str) -> Option<u32> {
    let rest = slot.trim().strip_prefix("Jewel ")?;
    rest.trim().parse::<u32>().ok()
}

fn is_slot_occupied(spec: &BuildSpec, slot: &str) -> bool {
    if let Some(node_id) = parse_jewel_slot_node_id(slot) {
        return spec.tree.jewels.contains_key(&node_id);
    }
    spec.items.iter().any(|it| {
        it.slot
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case(slot))
    })
}

fn slot_item_raw<'a>(spec: &'a BuildSpec, slot: &str) -> Option<&'a str> {
    let item = match parse_jewel_slot_node_id(slot) {
        Some(node_id) => {
            let key = spec.tree.jewels.get(&node_id)?;
            spec.items.iter().find(|it| &it.key == key)
        }
        None => spec.items.iter().find(|it| {
            it.slot
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(slot))
        }),
    }?;
    Some(item.raw.trim())
}

fn is_swap_slot(slot: &str) -> bool {
    slot.to_ascii_lowercase().ends_with(" swap")
}

/// Picks the slot for equipping `raw_item` on the live sheet: the requested slot, else the slot
/// already holding this exact item (so re-copying worn gear changes nothing), else an empty slot.
/// When several slots fit and all are filled (rings, one-handed weapons), the caller must name
/// the slot being replaced instead of guessing.
pub fn resolve_equip_slot(
    spec: &BuildSpec,
    valid_info: &ValidSlotsResult,
    explicit_slot: Option<&str>,
    raw_item: &str,
) -> Result<String> {
    if valid_info.valid_slots.is_empty() {
        bail!(
            "item '{}' ({}) cannot be equipped in any slot of this character",
            valid_info.item_name,
            valid_info.base_name
        );
    }
    if let Some(req) = explicit_slot.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(matched) = valid_info
            .valid_slots
            .iter()
            .find(|s| s.eq_ignore_ascii_case(req))
        {
            return Ok(matched.clone());
        }
        bail!(
            "slot '{}' is not valid for '{}' (valid slots: {})",
            req,
            valid_info.item_name,
            valid_info.valid_slots.join(", ")
        );
    }

    if let Some(worn) = valid_info
        .valid_slots
        .iter()
        .find(|slot| slot_item_raw(spec, slot) == Some(raw_item.trim()))
    {
        return Ok(worn.clone());
    }

    let primary: Vec<&String> = valid_info
        .valid_slots
        .iter()
        .filter(|s| !is_swap_slot(s))
        .collect();
    let pool: Vec<&String> = if primary.is_empty() {
        valid_info.valid_slots.iter().collect()
    } else {
        primary
    };
    if let Some(empty) = pool.iter().find(|s| !is_slot_occupied(spec, s)) {
        return Ok((*empty).clone());
    }
    if let [only] = pool.as_slice() {
        return Ok((*only).clone());
    }
    bail!(
        "every slot that fits '{}' is filled ({}); choose the slot it replaces",
        valid_info.item_name,
        pool.iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn make_unique_item_key(spec: &BuildSpec, slot: &str) -> String {
    let slug: String = slot
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let base = format!("live_{}", slug.trim_matches('_'));
    if !spec.items.iter().any(|it| it.key == base) {
        return base;
    }
    for n in 2..=9999 {
        let cand = format!("{base}_{n}");
        if !spec.items.iter().any(|it| it.key == cand) {
            return cand;
        }
    }
    format!("{base}_{}", spec.items.len() + 1)
}

fn remove_slot_item_inner(spec: &mut BuildSpec, slot: &str) -> Option<String> {
    if let Some(node_id) = parse_jewel_slot_node_id(slot) {
        let key = spec.tree.jewels.remove(&node_id)?;
        let pos = spec.items.iter().position(|it| it.key == key);
        return pos.map(|idx| {
            let removed = spec.items.remove(idx);
            let name = display_name_from_header(&removed.raw);
            if name.trim().is_empty() {
                removed.key
            } else {
                name
            }
        });
    }
    spec.runes.retain(|k, _| !k.eq_ignore_ascii_case(slot));
    let mut removed_name = None;
    spec.items.retain(|it| {
        let matches = it
            .slot
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case(slot));
        if matches && removed_name.is_none() {
            let name = display_name_from_header(&it.raw);
            removed_name = Some(if name.trim().is_empty() {
                it.key.clone()
            } else {
                name
            });
        }
        !matches
    });
    removed_name
}

pub fn apply_live_equip_mutation(
    spec: &mut BuildSpec,
    raw_item: &str,
    slot: &str,
    valid_info: &ValidSlotsResult,
) -> Option<String> {
    let replaced = remove_slot_item_inner(spec, slot);
    let blocks_offhand = valid_info.is_two_handed
        && !valid_info.item_type.eq_ignore_ascii_case("Bow")
        && !valid_info.flag_state.giants_blood
        && !valid_info.flag_state.lord_of_the_wilds;
    if blocks_offhand && slot.eq_ignore_ascii_case("Weapon 1") {
        let _ = remove_slot_item_inner(spec, "Weapon 2");
    }
    if blocks_offhand && slot.eq_ignore_ascii_case("Weapon 1 Swap") {
        let _ = remove_slot_item_inner(spec, "Weapon 2 Swap");
    }

    let key = make_unique_item_key(spec, slot);
    if let Some(node_id) = parse_jewel_slot_node_id(slot) {
        spec.items.push(ItemSpec {
            key: key.clone(),
            slot: None,
            raw: raw_item.to_string(),
            active: false,
            note: None,
            variant: None,
            variant_alts: Vec::new(),
            build_enabler: false,
            mod_ranges: Default::default(),
        });
        spec.tree.jewels.insert(node_id, key);
        return replaced;
    }

    let lower = slot.to_ascii_lowercase();
    let active_charms = spec
        .items
        .iter()
        .filter(|it| {
            it.active
                && it
                    .slot
                    .as_deref()
                    .is_some_and(|s| s.to_ascii_lowercase().starts_with("charm "))
        })
        .count();
    let active = lower.starts_with("flask ")
        || (lower.starts_with("charm ")
            && active_charms < usize::from(valid_info.charm_limit.max(1)));
    spec.items.push(ItemSpec {
        key,
        slot: Some(slot.to_string()),
        raw: raw_item.to_string(),
        active,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
        mod_ranges: Default::default(),
    });
    replaced
}

pub fn apply_live_unequip_mutation(spec: &mut BuildSpec, slot: &str) -> Result<Option<String>> {
    let trimmed = slot.trim();
    if trimmed.is_empty() {
        bail!("slot must not be empty when unequipping");
    }
    Ok(remove_slot_item_inner(spec, trimmed))
}

pub struct LiveTreeToggleParams<'a> {
    pub node_id: u32,
    pub allocated: bool,
    pub pool: Option<&'a str>,
    pub attribute: Option<&'a str>,
    pub variant_effect_id: Option<u32>,
}

pub fn apply_live_tree_toggle(
    spec: &mut BuildSpec,
    planned_spec: Option<&BuildSpec>,
    graph: &PassiveGraph,
    params: LiveTreeToggleParams<'_>,
) -> Result<()> {
    let LiveTreeToggleParams {
        node_id,
        allocated,
        pool,
        attribute,
        variant_effect_id,
    } = params;
    let Some(node) = graph.node(node_id) else {
        bail!("passive node {node_id} does not exist in PoE 2 v1.0 tree");
    };
    if node.is_start_node() {
        bail!("cannot toggle class or ascendancy start node {node_id}");
    }

    spec.tree.nodes.retain(|&id| id != node_id);
    spec.tree.weapon_set_1.retain(|&id| id != node_id);
    spec.tree.weapon_set_2.retain(|&id| id != node_id);
    spec.tree.weapon_set_3.retain(|&id| id != node_id);

    if allocated {
        match pool.unwrap_or("set0").trim().to_ascii_lowercase().as_str() {
            "ws1" | "weapon_set_1" => spec.tree.weapon_set_1.push(node_id),
            "ws2" | "weapon_set_2" => spec.tree.weapon_set_2.push(node_id),
            "ws3" | "weapon_set_3" => spec.tree.weapon_set_3.push(node_id),
            _ => spec.tree.nodes.push(node_id),
        }
        if !spec.tree.allocation_order.contains(&node_id) {
            spec.tree.allocation_order.push(node_id);
        }
        let resolved_attr = attribute
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
            .or_else(|| planned_spec.and_then(|p| find_planned_attr_choice(p, node_id)));
        if let Some(attr) = resolved_attr {
            clear_node_attr(spec, node_id);
            match attr.as_str() {
                "str" | "strength" => spec.tree.attributes.str.push(node_id),
                "dex" | "dexterity" => spec.tree.attributes.dex.push(node_id),
                "int" | "intelligence" => spec.tree.attributes.int.push(node_id),
                _ => {}
            }
        }
        if let Some(eff_id) = variant_effect_id
            .or_else(|| planned_spec.and_then(|p| p.tree.variants.get(&node_id).copied()))
        {
            spec.tree.variants.insert(node_id, eff_id);
        }
    } else {
        clear_node_attr(spec, node_id);
    }

    let alloc: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .chain(spec.tree.weapon_set_1.iter())
        .chain(spec.tree.weapon_set_2.iter())
        .chain(spec.tree.weapon_set_3.iter())
        .copied()
        .collect();
    spec.tree.jewels.retain(|nid, _| alloc.contains(nid));
    spec.tree.variants.retain(|nid, _| alloc.contains(nid));
    spec.tree.allocation_order.retain(|nid| alloc.contains(nid));
    spec.tree.attributes.str.retain(|nid| alloc.contains(nid));
    spec.tree.attributes.dex.retain(|nid| alloc.contains(nid));
    spec.tree.attributes.int.retain(|nid| alloc.contains(nid));
    spec.tree
        .attributes
        .other
        .retain(|nid, _| alloc.contains(nid));
    Ok(())
}

fn clear_node_attr(spec: &mut BuildSpec, node_id: u32) {
    spec.tree.attributes.str.retain(|&id| id != node_id);
    spec.tree.attributes.dex.retain(|&id| id != node_id);
    spec.tree.attributes.int.retain(|&id| id != node_id);
    spec.tree.attributes.other.remove(&node_id);
}

/// Allocates passives the player took in game, given by their `Client.txt` string ids, on the
/// live sheet in log order. An allocation is kept only when the tree stays legal at the live
/// level and act, so an event misattributed to this character is rejected instead of corrupting
/// the tree, and an attribute node is kept only when the plan names its attribute, since the log
/// does not. Returns the string ids applied (or already allocated) and a reason for each rejection.
pub fn apply_logged_passive_allocations(
    spec: &mut BuildSpec,
    planned_spec: Option<&BuildSpec>,
    graph: &PassiveGraph,
    ms_ctx: &MilestoneContext,
    string_ids: &[String],
) -> (Vec<String>, Vec<String>) {
    let (mut applied, mut rejected) = (Vec::new(), Vec::new());
    for sid in string_ids {
        let Some((&node_id, node)) = graph
            .nodes()
            .iter()
            .find(|(_, n)| n.string_id.eq_ignore_ascii_case(sid))
        else {
            rejected.push(format!("{sid} (unknown passive id)"));
            continue;
        };
        let t = &spec.tree;
        if [&t.nodes, &t.weapon_set_1, &t.weapon_set_2, &t.weapon_set_3]
            .iter()
            .any(|set| set.contains(&node_id))
        {
            applied.push(sid.clone());
            continue;
        }
        if node.is_generic_attribute
            && !planned_spec.is_some_and(|p| find_planned_attr_choice(p, node_id).is_some())
        {
            rejected.push(format!(
                "{} {sid} (Client.txt does not log the attribute picked)",
                node.name
            ));
            continue;
        }
        let before = spec.clone();
        if spec.character.ascendancy.is_empty()
            && let Some(asc) = node
                .ascendancy_id
                .as_deref()
                .and_then(|a| graph.ascendancy(a))
            && asc.class_name.eq_ignore_ascii_case(&spec.character.class)
        {
            spec.character.ascendancy = asc.id.clone();
        }
        let pool = planned_spec.and_then(|p| {
            [
                (&p.tree.weapon_set_1, "ws1"),
                (&p.tree.weapon_set_2, "ws2"),
                (&p.tree.weapon_set_3, "ws3"),
            ]
            .into_iter()
            .find(|(set, _)| set.contains(&node_id))
            .map(|(_, pool)| pool)
        });
        let toggled = apply_live_tree_toggle(
            spec,
            planned_spec,
            graph,
            LiveTreeToggleParams {
                node_id,
                allocated: true,
                pool,
                attribute: None,
                variant_effect_id: None,
            },
        );
        if toggled.is_ok() && validate_tree_inferred(graph, spec, ms_ctx, false).1.legal {
            applied.push(sid.clone());
        } else {
            *spec = before;
            rejected.push(format!(
                "{} {sid} (not connected or over the point budget)",
                node.name
            ));
        }
    }
    (applied, rejected)
}

fn find_planned_attr_choice(planned: &BuildSpec, node_id: u32) -> Option<String> {
    if planned.tree.attributes.str.contains(&node_id) {
        Some("str".to_string())
    } else if planned.tree.attributes.dex.contains(&node_id) {
        Some("dex".to_string())
    } else if planned.tree.attributes.int.contains(&node_id) {
        Some("int".to_string())
    } else {
        None
    }
}
