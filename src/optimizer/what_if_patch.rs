use std::collections::BTreeSet;
use std::str::FromStr;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, MilestoneContext};
use crate::guardrails::primary_skill_group_for_ws;
use crate::pob::{DeltaNodeAdd, DeltaOverride};
use crate::tree::{PassiveGraph, TreeValidationReport, ViolationCode, validate_tree_inferred};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttrChoice {
    Str,
    Dex,
    Int,
}

impl FromStr for AttrChoice {
    type Err = anyhow::Error;

    fn from_str(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "str" | "strength" => Ok(Self::Str),
            "dex" | "dexterity" => Ok(Self::Dex),
            "int" | "intelligence" => Ok(Self::Int),
            other => bail!("invalid attribute choice '{other}' (expected str, dex, or int)"),
        }
    }
}

impl AttrChoice {
    pub fn pob2_name(self) -> &'static str {
        match self {
            Self::Str => "Strength",
            Self::Dex => "Dexterity",
            Self::Int => "Intelligence",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeAdd {
    pub id: u32,
    #[serde(default)]
    pub weapon_set: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribute: Option<AttrChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_effect_id: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NodePatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<NodeAdd>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<u32>,
}

pub struct PreparedPatch {
    pub delta: DeltaOverride,
    pub cascade: Vec<u32>,
    pub validation: TreeValidationReport,
    pub target_ws: u8,
}

fn strip_nodes(spec: &mut BuildSpec, ids: &BTreeSet<u32>) {
    let tree = &mut spec.tree;
    for list in [
        &mut tree.nodes,
        &mut tree.weapon_set_1,
        &mut tree.weapon_set_2,
        &mut tree.weapon_set_3,
        &mut tree.attributes.str,
        &mut tree.attributes.dex,
        &mut tree.attributes.int,
    ] {
        list.retain(|id| !ids.contains(id));
    }
    tree.attributes.other.retain(|id, _| !ids.contains(id));
    tree.variants.retain(|id, _| !ids.contains(id));
}

pub fn prepare_patch(
    graph: &PassiveGraph,
    base: &BuildSpec,
    milestone_ctx: &MilestoneContext,
    strict_ws_pool: bool,
    patch: &NodePatch,
) -> Result<PreparedPatch> {
    let mut candidate = base.clone();
    let mut remove_set: BTreeSet<u32> = patch.remove.iter().copied().collect();
    let add_ids: BTreeSet<u32> = patch.add.iter().map(|a| a.id).collect();
    for add in &patch.add {
        if add.weapon_set > 3 {
            bail!("invalid weapon_set {} for node {}", add.weapon_set, add.id);
        }
        let was_allocated = candidate.tree.nodes.contains(&add.id)
            || candidate.tree.weapon_set_1.contains(&add.id)
            || candidate.tree.weapon_set_2.contains(&add.id)
            || candidate.tree.weapon_set_3.contains(&add.id);
        if was_allocated {
            remove_set.insert(add.id);
        }
    }

    strip_nodes(&mut candidate, &remove_set);

    let mut delta_adds: Vec<DeltaNodeAdd> = Vec::with_capacity(patch.add.len());
    let mut edited_non_zero_ws: BTreeSet<u8> = BTreeSet::new();
    for add in &patch.add {
        match add.weapon_set {
            0 => candidate.tree.nodes.push(add.id),
            1 => candidate.tree.weapon_set_1.push(add.id),
            2 => candidate.tree.weapon_set_2.push(add.id),
            3 => candidate.tree.weapon_set_3.push(add.id),
            _ => unreachable!(),
        }
        if add.weapon_set != 0 {
            edited_non_zero_ws.insert(add.weapon_set);
        }
        let attr_opt = add.attribute.map(|attr| {
            match attr {
                AttrChoice::Str => candidate.tree.attributes.str.push(add.id),
                AttrChoice::Dex => candidate.tree.attributes.dex.push(add.id),
                AttrChoice::Int => candidate.tree.attributes.int.push(add.id),
            }
            attr.pob2_name().to_string()
        });
        if let Some(effect_id) = add.variant_effect_id {
            candidate.tree.variants.insert(add.id, effect_id);
        }
        delta_adds.push(DeltaNodeAdd {
            node_id: add.id,
            alloc_mode: add.weapon_set,
            attribute: attr_opt,
            variant_effect_id: add.variant_effect_id,
        });
    }

    let mut cascade = Vec::new();
    let mut validation = validate_tree_inferred(graph, &candidate, milestone_ctx, strict_ws_pool).1;
    for _ in 0..8 {
        let mut drop_ids = BTreeSet::new();
        for v in &validation.violations {
            if matches!(
                v.code,
                ViolationCode::DisconnectedNode | ViolationCode::WeaponSetPathViolation
            ) {
                for &nid in &v.node_ids {
                    if !add_ids.contains(&nid) {
                        drop_ids.insert(nid);
                    }
                }
            }
        }
        if drop_ids.is_empty() {
            break;
        }
        strip_nodes(&mut candidate, &drop_ids);
        cascade.extend(drop_ids.iter().copied());
        remove_set.extend(drop_ids.iter().copied());
        validation = validate_tree_inferred(graph, &candidate, milestone_ctx, strict_ws_pool).1;
    }

    let target_ws = if edited_non_zero_ws.len() == 1 {
        *edited_non_zero_ws.iter().next().expect("single ws")
    } else {
        base.character.weapon_set.clamp(1, 3)
    };
    let primary_group = primary_skill_group_for_ws(base, target_ws);
    let remove_list: Vec<u32> = remove_set.into_iter().collect();
    let delta = DeltaOverride {
        add_nodes: (!delta_adds.is_empty()).then_some(delta_adds),
        remove_nodes: (!remove_list.is_empty()).then_some(remove_list),
        weapon_set: Some(target_ws),
        main_socket_group: Some(primary_group),
        use_full_dps: Some(true),
        ..Default::default()
    };

    Ok(PreparedPatch {
        delta,
        cascade,
        validation,
        target_ws,
    })
}
