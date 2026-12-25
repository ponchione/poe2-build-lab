use crate::buildspec::{BuildSpec, MilestoneContext};
use crate::guardrails::types::collect_allocated_passives;
use crate::optimizer::greedy_support::default_attribute_for_class;
use crate::pob::AttributeChoice;
use crate::tree::{PassiveGraph, ViolationCode, validate_tree_inferred};

use super::live_gear::{LiveTreeToggleParams, apply_live_tree_toggle};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedAllocation {
    pub string_id: String,
    pub after_cursor: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoggedAllocationOutcome {
    pub applied: Vec<String>,
    pub provisional: Vec<u32>,
    pub reallocated: Vec<u32>,
    pub rejected: Vec<RejectedAllocation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedAllocation {
    pub string_id: String,
    pub node_id: Option<u32>,
    pub name: String,
    pub reason: RejectReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    UnknownId,
    NotConnected,
    OverBudget,
}

impl RejectReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownId => "unknown_id",
            Self::NotConnected => "not_connected",
            Self::OverBudget => "over_budget",
        }
    }
}

pub fn parse_attr_short(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "str" => Some("str"),
        "dex" => Some("dex"),
        "int" => Some("int"),
        _ => None,
    }
}

pub fn attr_display_label(short: &str) -> &str {
    match short {
        "str" => "Str",
        "dex" => "Dex",
        "int" => "Int",
        _ => short,
    }
}

pub fn default_attr_short_for_class(graph: &PassiveGraph, class_name: &str) -> &'static str {
    match default_attribute_for_class(graph, class_name) {
        AttributeChoice::Strength => "str",
        AttributeChoice::Dexterity => "dex",
        AttributeChoice::Intelligence => "int",
    }
}

pub fn node_pool(spec: &BuildSpec, node_id: u32) -> Option<&'static str> {
    if spec.tree.weapon_set_1.contains(&node_id) {
        Some("ws1")
    } else if spec.tree.weapon_set_2.contains(&node_id) {
        Some("ws2")
    } else if spec.tree.weapon_set_3.contains(&node_id) {
        Some("ws3")
    } else if spec.tree.nodes.contains(&node_id) {
        Some("set0")
    } else {
        None
    }
}

pub fn node_attribute_choice(spec: &BuildSpec, node_id: u32) -> Option<&'static str> {
    if spec.tree.attributes.str.contains(&node_id) {
        Some("str")
    } else if spec.tree.attributes.dex.contains(&node_id) {
        Some("dex")
    } else if spec.tree.attributes.int.contains(&node_id) {
        Some("int")
    } else {
        None
    }
}

pub fn allocated_generic_attribute_nodes(spec: &BuildSpec, graph: &PassiveGraph) -> Vec<u32> {
    collect_allocated_passives(spec, None)
        .into_iter()
        .filter(|&id| graph.node(id).is_some_and(|n| n.is_generic_attribute))
        .collect()
}

pub fn normalize_confirmed_attributes(
    confirmed: &mut Vec<u32>,
    spec: &BuildSpec,
    graph: &PassiveGraph,
) {
    let valid = allocated_generic_attribute_nodes(spec, graph);
    confirmed.retain(|id| valid.contains(id));
    confirmed.sort_unstable();
    confirmed.dedup();
}

/// Allocates passives the player took in game, given by their `Client.txt` string ids, on the
/// live sheet in log order. Generic attribute nodes take the planned choice or the class default
/// provisionally so dependent paths remain connected; already-allocated nodes logged after the
/// cursor are flagged in `reallocated`; illegal allocations restore state and record their reason.
pub fn apply_logged_passive_allocations(
    spec: &mut BuildSpec,
    planned_spec: Option<&BuildSpec>,
    graph: &PassiveGraph,
    ms_ctx: &MilestoneContext,
    allocations: &[LoggedAllocation],
) -> LoggedAllocationOutcome {
    let mut outcome = LoggedAllocationOutcome::default();
    for alloc in allocations {
        let sid = &alloc.string_id;
        let Some(node) = graph
            .nodes()
            .iter()
            .find(|n| n.string_id.eq_ignore_ascii_case(sid))
        else {
            outcome.rejected.push(RejectedAllocation {
                string_id: sid.clone(),
                node_id: None,
                name: sid.clone(),
                reason: RejectReason::UnknownId,
            });
            continue;
        };
        let node_id = node.skill_id;
        if node_pool(spec, node_id).is_some() {
            outcome.applied.push(sid.clone());
            if alloc.after_cursor {
                outcome.reallocated.push(node_id);
            }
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
        let provisional_attr = node.is_generic_attribute.then(|| {
            planned_spec
                .and_then(|p| node_attribute_choice(p, node_id))
                .unwrap_or_else(|| default_attr_short_for_class(graph, &spec.character.class))
        });
        let legality = apply_live_tree_toggle(
            spec,
            planned_spec,
            graph,
            LiveTreeToggleParams {
                node_id,
                allocated: true,
                pool,
                attribute: provisional_attr,
                variant_effect_id: None,
            },
        )
        .map(|()| validate_tree_inferred(graph, spec, ms_ctx, false).1);
        if legality.as_ref().is_ok_and(|v| v.legal) {
            outcome.applied.push(sid.clone());
            if node.is_generic_attribute {
                outcome.provisional.push(node_id);
            }
            continue;
        }
        *spec = before;
        let over_budget = legality.is_ok_and(|v| {
            v.violations.iter().any(|v| {
                matches!(
                    v.code,
                    ViolationCode::PassivePointsOverspent | ViolationCode::WeaponSetPointsOverspent
                )
            })
        });
        outcome.rejected.push(RejectedAllocation {
            string_id: sid.clone(),
            node_id: Some(node_id),
            name: node.name.clone(),
            reason: if over_budget {
                RejectReason::OverBudget
            } else {
                RejectReason::NotConnected
            },
        });
    }
    outcome
}
