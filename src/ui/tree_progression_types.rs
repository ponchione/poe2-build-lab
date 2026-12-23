use std::collections::BTreeSet;

use serde::Serialize;

use crate::buildspec::BuildSpec;
use crate::tree::{PassiveGraph, PassiveNode};

use super::api::StagedMilestoneView;

#[derive(Debug, Clone, Default, Serialize)]
pub struct TreeProgressionView {
    pub current_milestone: String,
    pub current_level: u8,
    pub has_live_spec: bool,
    pub total_points: usize,
    pub total_ascendancy_points: usize,
    pub live_allocated_count: usize,
    pub next_step_index: Option<usize>,
    pub acts: Vec<TreeProgressionAct>,
    pub steps: Vec<TreeProgressionStep>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TreeProgressionAct {
    pub milestone: String,
    pub label: String,
    pub level: u8,
    pub is_current: bool,
    pub start_step_index: usize,
    pub end_step_index: usize,
    pub points_added: usize,
    pub asc_added: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TreeProgressionStep {
    pub step_index: usize,
    pub point_number: Option<usize>,
    pub node_id: u32,
    pub name: String,
    pub kind: String,
    pub pool: String,
    pub action: String,
    pub milestone: String,
    pub estimated_level: u8,
    pub source_kind: String,
    pub source_label: String,
    pub short_badge: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quest_banner: Option<String>,
    pub cluster_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attribute_choice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jewel_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired_with: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    pub stats: Vec<String>,
    pub live_done: bool,
}

pub(crate) struct StepSlotMeta {
    pub(crate) estimated_level: u8,
    pub(crate) source_kind: String,
    pub(crate) source_label: String,
    pub(crate) short_badge: String,
    pub(crate) quest_banner: Option<String>,
}

pub(crate) struct StepBuilder<'a> {
    pub(crate) graph: &'a PassiveGraph,
    pub(crate) spec: &'a BuildSpec,
    pub(crate) cls_opt: Option<&'a str>,
    pub(crate) asc_opt: Option<&'a str>,
    pub(crate) live_nodes: &'a BTreeSet<u32>,
    pub(crate) has_live: bool,
}

impl<'a> StepBuilder<'a> {
    pub(crate) fn resolve(&self, nid: u32) -> Option<&'a PassiveNode> {
        self.graph.resolve_node_ref(nid, self.cls_opt, self.asc_opt)
    }

    pub(crate) fn build_step(
        &self,
        nid: u32,
        pool: &str,
        action: &str,
        stage: &StagedMilestoneView,
        point_number: Option<usize>,
        slot: StepSlotMeta,
    ) -> TreeProgressionStep {
        let node = self.resolve(nid);
        let name = node
            .map(|n| n.name.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("Node #{nid}"));
        let kind = node.map(node_kind_label).unwrap_or("small").to_string();
        let attribute_choice = find_attr_choice(
            &stage.attributes.str,
            &stage.attributes.dex,
            &stage.attributes.int,
            nid,
        )
        .or_else(|| {
            let a = &self.spec.tree.attributes;
            find_attr_choice(&a.str, &a.dex, &a.int, nid)
        });
        let variant_name = node.and_then(|n| resolve_variant_name(self.spec, stage, n, nid));
        let jewel_name = resolve_jewel_name(self.spec, nid);
        let stats: Vec<String> = node
            .map(|n| {
                n.clean_stats
                    .iter()
                    .take(3)
                    .map(|s| s.replace('\n', " · "))
                    .collect()
            })
            .unwrap_or_default();
        let live_done = if !self.has_live {
            false
        } else if action == "respec" {
            !self.live_nodes.contains(&nid)
        } else {
            self.live_nodes.contains(&nid)
        };
        TreeProgressionStep {
            step_index: 0,
            point_number,
            node_id: nid,
            name,
            kind,
            pool: pool.to_string(),
            action: action.to_string(),
            milestone: stage.milestone.clone(),
            estimated_level: slot.estimated_level,
            source_kind: slot.source_kind,
            source_label: slot.source_label,
            short_badge: slot.short_badge,
            quest_banner: slot.quest_banner,
            cluster_name: String::new(),
            attribute_choice,
            variant_name,
            jewel_name,
            paired_with: None,
            why: None,
            stats,
            live_done,
        }
    }
}

pub(crate) fn node_kind_label(node: &PassiveNode) -> &'static str {
    if node.is_keystone {
        "keystone"
    } else if node.is_notable {
        "notable"
    } else if node.is_jewel_socket {
        "jewel"
    } else if node.is_multiple_choice_variant {
        "variant"
    } else if node.is_multiple_choice {
        "choice"
    } else if node.is_multiple_choice_option {
        "choice_option"
    } else if node.is_generic_attribute {
        "attribute"
    } else {
        "small"
    }
}

pub(crate) fn is_landmark_kind(kind: &str) -> bool {
    matches!(
        kind,
        "notable" | "keystone" | "jewel" | "variant" | "choice"
    )
}

fn find_attr_choice(str_ids: &[u32], dex_ids: &[u32], int_ids: &[u32], nid: u32) -> Option<String> {
    if str_ids.contains(&nid) {
        Some("STR".to_string())
    } else if dex_ids.contains(&nid) {
        Some("DEX".to_string())
    } else if int_ids.contains(&nid) {
        Some("INT".to_string())
    } else {
        None
    }
}

fn resolve_variant_name(
    spec: &BuildSpec,
    stage: &StagedMilestoneView,
    node: &PassiveNode,
    nid: u32,
) -> Option<String> {
    let eff_id = stage
        .variants
        .get(&nid.to_string())
        .copied()
        .or_else(|| spec.tree.variants.get(&nid).copied())?;
    node.variant_effects
        .iter()
        .find(|v| v.effect_id == eff_id)
        .map(|v| {
            if v.name.trim().is_empty() {
                format!("#{eff_id}")
            } else {
                v.name.clone()
            }
        })
        .or_else(|| Some(format!("#{eff_id}")))
}

fn resolve_jewel_name(spec: &BuildSpec, nid: u32) -> Option<String> {
    let key = spec.tree.jewels.get(&nid)?;
    let item = spec.items.iter().find(|it| &it.key == key)?;
    let mut non_meta =
        item.raw.lines().map(str::trim).filter(|l| {
            !l.is_empty() && !l.starts_with("Rarity:") && !l.starts_with("Item Class:")
        });
    let first = non_meta.next()?;
    let second = non_meta.next();
    if let Some(base) = second
        && !base.starts_with("--------")
        && !base.contains(':')
    {
        Some(format!("{first} ({base})"))
    } else {
        Some(first.to_string())
    }
}

/// Assigns goal-oriented landmark cluster names across consecutive travel nodes. Free quest
/// rewards sit off the path, so they never name the points spent around them.
pub(crate) fn assign_cluster_names(all_steps: &mut [TreeProgressionStep]) {
    let (free, mut steps): (Vec<_>, Vec<_>) =
        all_steps.iter_mut().partition(|s| s.source_kind == "free");
    for step in free {
        step.cluster_name = "Free Rewards".to_string();
    }
    let len = steps.len();
    let mut i = 0usize;
    while i < len {
        if steps[i].action == "respec" {
            steps[i].cluster_name = "Respec Adjustments".to_string();
            i += 1;
            continue;
        }
        let pool = steps[i].pool.clone();
        let milestone = steps[i].milestone.clone();
        let mut j = i;
        let mut found_landmark: Option<String> = None;
        while j < len
            && steps[j].action == "allocate"
            && steps[j].pool == pool
            && steps[j].milestone == milestone
        {
            if is_landmark_kind(&steps[j].kind) {
                found_landmark = Some(steps[j].name.clone());
                j += 1;
                break;
            }
            j += 1;
        }
        let label = match found_landmark {
            Some(name) => format_pool_cluster(&pool, &name),
            None => {
                let lookahead = steps[j..].iter().find(|s| {
                    s.action == "allocate" && s.pool == pool && is_landmark_kind(&s.kind)
                });
                match lookahead {
                    Some(next) => format_pool_cluster(&pool, &format!("Path to {}", next.name)),
                    None => match pool.as_str() {
                        "ws1" => "WS 1 Branch".to_string(),
                        "ws2" => "WS 2 Branch".to_string(),
                        "ws3" => "WS 3 Branch".to_string(),
                        "asc" => "Ascendancy Passives".to_string(),
                        _ => "Travel & Core Stats".to_string(),
                    },
                }
            }
        };
        for step in &mut steps[i..j] {
            step.cluster_name = label.clone();
        }
        i = j;
    }
}

fn format_pool_cluster(pool: &str, name: &str) -> String {
    match pool {
        "asc" => format!("Ascendancy: {name}"),
        "ws1" => format!("WS 1: {name}"),
        "ws2" => format!("WS 2: {name}"),
        "ws3" => format!("WS 3: {name}"),
        _ => name.to_string(),
    }
}
