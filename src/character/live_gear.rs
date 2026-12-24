use std::collections::BTreeSet;

use anyhow::{Result, bail};

use crate::buildspec::{BuildSpec, ItemSpec};
use crate::copilot::display_name_from_header;
use crate::pob::ValidSlotsResult;
use crate::tree::PassiveGraph;

use super::live_log_tree::find_planned_attr_choice;
use super::live_uptime::{apply_live_uptime_claim, clear_slot_uptime_claims, slot_uptime_claim};

pub fn parse_jewel_slot_node_id(slot: &str) -> Option<u32> {
    let rest = slot.trim().strip_prefix("Jewel ")?;
    rest.trim().parse::<u32>().ok()
}

pub(crate) fn is_slot_occupied(spec: &BuildSpec, slot: &str) -> bool {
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

/// A copied item that is already on the live sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WornItem {
    pub slot: String,
    /// `true` when runes, quality, or crafting changed its text since it was saved.
    pub changed: bool,
}

/// Item text without the lines and marks that change while the item stays the same: charges left
/// and requirements the wearer does not meet yet.
pub fn stable_item_text(raw: &str) -> String {
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("Currently has "))
        .map(|line| line.replace(" (unmet)", ""))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Name, base, and item level of a rare, which stay fixed when the item is improved. Other
/// rarities share names, so two different ones can look alike.
fn rare_identity(raw: &str) -> Option<(String, &str)> {
    let field = |prefix: &str| {
        raw.lines()
            .find_map(|line| line.trim().strip_prefix(prefix))
            .map(str::trim)
    };
    field("Rarity:").filter(|rarity| rarity.eq_ignore_ascii_case("rare"))?;
    Some((display_name_from_header(raw), field("Item Level:")?))
}

/// The slot already holding `raw_item`, so copying worn gear is recognised instead of judged.
pub fn find_worn_item(spec: &BuildSpec, raw_item: &str) -> Option<WornItem> {
    let slot_of = |item: &ItemSpec| {
        item.slot.clone().or_else(|| {
            spec.tree
                .jewels
                .iter()
                .find(|(_, key)| **key == item.key)
                .map(|(node_id, _)| format!("Jewel {node_id}"))
        })
    };
    let text = stable_item_text(raw_item);
    let identity = rare_identity(raw_item);
    let same = spec
        .items
        .iter()
        .find(|it| stable_item_text(&it.raw) == text)
        .map(|it| (it, false));
    let improved = || {
        spec.items
            .iter()
            .find(|it| identity.is_some() && rare_identity(&it.raw) == identity)
            .map(|it| (it, true))
    };
    let (item, changed) = same.or_else(improved)?;
    slot_of(item).map(|slot| WornItem { slot, changed })
}

fn is_swap_slot(slot: &str) -> bool {
    slot.to_ascii_lowercase().ends_with(" swap")
}

/// Picks the slot for equipping `raw_item` on the live sheet: the requested slot, else the slot
/// already holding this item, else an empty slot. When several slots fit and all are filled (rings,
/// one-handed weapons), the caller must name the slot being replaced.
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

    if let Some(worn) = find_worn_item(spec, raw_item)
        && valid_info.valid_slots.contains(&worn.slot)
    {
        return Ok(worn.slot);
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

fn item_display_or_key(it: &ItemSpec) -> String {
    let name = display_name_from_header(&it.raw);
    if name.trim().is_empty() {
        it.key.clone()
    } else {
        name
    }
}

fn live_item(key: String, slot: Option<String>, raw: &str) -> ItemSpec {
    ItemSpec {
        key,
        slot,
        raw: raw.to_string(),
        active: false,
        note: None,
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
        mod_ranges: Default::default(),
    }
}

fn remove_slot_item_inner(spec: &mut BuildSpec, slot: &str) -> Option<String> {
    if let Some(node_id) = parse_jewel_slot_node_id(slot) {
        let key = spec.tree.jewels.remove(&node_id)?;
        let idx = spec.items.iter().position(|it| it.key == key)?;
        return Some(item_display_or_key(&spec.items.remove(idx)));
    }
    clear_slot_uptime_claims(spec, slot);
    spec.runes.retain(|k, _| !k.eq_ignore_ascii_case(slot));
    let mut removed_name = None;
    spec.items.retain(|it| {
        let matches = it
            .slot
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case(slot));
        if matches && removed_name.is_none() {
            removed_name = Some(item_display_or_key(it));
        }
        !matches
    });
    removed_name
}

pub fn apply_live_equip_mutation(
    spec: &mut BuildSpec,
    raw_item: &str,
    slot: &str,
) -> Result<Option<String>> {
    let kept = slot_item_raw(spec, slot)
        .filter(|old| display_name_from_header(old) == display_name_from_header(raw_item))
        .and_then(|_| slot_uptime_claim(spec, slot));
    let replaced = remove_slot_item_inner(spec, slot);

    let key = make_unique_item_key(spec, slot);
    if let Some(node_id) = parse_jewel_slot_node_id(slot) {
        spec.items.push(live_item(key.clone(), None, raw_item));
        spec.tree.jewels.insert(node_id, key);
        return Ok(replaced);
    }

    spec.items
        .push(live_item(key, Some(slot.to_string()), raw_item));
    if let Some(u) = kept {
        apply_live_uptime_claim(spec, slot, Some(u))?;
    }
    Ok(replaced)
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

    retain_tree_maps_for_allocated(spec);
    Ok(())
}

pub(crate) fn retain_tree_maps_for_allocated(spec: &mut BuildSpec) {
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
}

fn clear_node_attr(spec: &mut BuildSpec, node_id: u32) {
    spec.tree.attributes.str.retain(|&id| id != node_id);
    spec.tree.attributes.dex.retain(|&id| id != node_id);
    spec.tree.attributes.int.retain(|&id| id != node_id);
    spec.tree.attributes.other.remove(&node_id);
}
