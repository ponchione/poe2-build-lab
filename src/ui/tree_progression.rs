use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use anyhow::Result;

use crate::buildspec::{BuildSpec, milestone_display_label};
use crate::optimizer::{build_leveling_allocation_order, plan_why_map, read_pick_provenance};
use crate::tree::{EngineTreeGrants, PassiveGraph};

use super::api::{LoadedGameResources, StagedMilestoneView};
use super::tree_progression_schedule::{
    PointSlot, StageTracker, ascendancy_slot_for_point, bfs_order_from_roots, build_point_schedule,
    load_quest_point_grants, order_connected_subset,
};
use super::tree_progression_types::{StepBuilder, StepSlotMeta, assign_cluster_names};

pub use super::tree_progression_types::{
    TreeProgressionAct, TreeProgressionStep, TreeProgressionView,
};

/// Computes the canonical leveling order for Set 0 main-tree nodes, preserving an explicit
/// `spec.tree.allocation_order` prefix when present or synthesizing a cluster-first order.
pub fn resolve_set0_leveling_order(graph: &PassiveGraph, spec: &BuildSpec) -> Vec<u32> {
    let grants = EngineTreeGrants::infer_from_tree_with_strict(graph, spec, false);
    let pinned: BTreeSet<u32> = if spec.tree.allocation_order.is_empty() {
        BTreeSet::new()
    } else {
        spec.tree.allocation_order.iter().copied().collect()
    };
    build_leveling_allocation_order(
        graph,
        spec,
        &grants,
        &pinned,
        &spec.tree.allocation_order,
        &[],
    )
}

/// Builds the level-by-level Passive Tree Progression guide across all staged Act milestones.
pub fn build_tree_progression_sync(
    char_dir: &Path,
    base_spec: &BuildSpec,
    staged_milestones: &[StagedMilestoneView],
    effective_milestone: &str,
    current_level: u8,
    res: &LoadedGameResources,
) -> Result<TreeProgressionView> {
    let live_path = char_dir.join("live.toml");
    let live_spec = live_path
        .is_file()
        .then(|| BuildSpec::from_file(&live_path).ok())
        .flatten();
    let has_live = live_spec.is_some();
    let mut live_nodes: BTreeSet<u32> = BTreeSet::new();
    if let Some(ref live) = live_spec {
        live_nodes.extend(live.tree.nodes.iter().copied());
        live_nodes.extend(live.tree.weapon_set_1.iter().copied());
        live_nodes.extend(live.tree.weapon_set_2.iter().copied());
        live_nodes.extend(live.tree.weapon_set_3.iter().copied());
    }

    let db = res.db_pool.checkout()?;
    let quest_grants = load_quest_point_grants(&db)?;
    let max_stage_level = staged_milestones
        .iter()
        .map(|s| s.level)
        .max()
        .unwrap_or(base_spec.character.level)
        .max(base_spec.character.level)
        .max(2);
    let schedule = build_point_schedule(&res.milestones, &quest_grants, max_stage_level);

    let cls_opt = (!base_spec.character.class.trim().is_empty())
        .then_some(base_spec.character.class.as_str());
    let asc_info = (!base_spec.character.ascendancy.trim().is_empty())
        .then(|| res.graph.ascendancy(&base_spec.character.ascendancy))
        .flatten();
    let builder = StepBuilder {
        graph: &res.graph,
        spec: base_spec,
        cls_opt,
        asc_opt: asc_info.map(|a| a.id.as_str()),
        live_nodes: &live_nodes,
        has_live,
    };

    let full_set0_order = resolve_set0_leveling_order(&res.graph, base_spec);
    let mut set0_rank: HashMap<u32, usize> = HashMap::with_capacity(full_set0_order.len());
    for (idx, &nid) in full_set0_order.iter().enumerate() {
        set0_rank.entry(nid).or_insert(idx);
    }

    let grants = EngineTreeGrants::infer_from_tree_with_strict(&res.graph, base_spec, false);
    let mut main_roots: BTreeSet<u32> = res
        .graph
        .class(&base_spec.character.class)
        .map(|c| c.start_node_id)
        .into_iter()
        .collect();
    main_roots.extend(grants.alternate_class_start_nodes.iter().copied());

    let asc_roots: BTreeSet<u32> = asc_info.map(|a| a.start_node_id).into_iter().collect();
    let asc_rank: HashMap<u32, usize> = base_spec
        .tree
        .nodes
        .iter()
        .enumerate()
        .map(|(i, &id)| (id, i))
        .collect();

    let mut tracker = StageTracker::new();
    let mut steps: Vec<TreeProgressionStep> = Vec::new();
    let mut acts: Vec<TreeProgressionAct> = Vec::new();

    for stage in staged_milestones {
        let act_start = steps.len() + 1;
        let pts_before = tracker.main_pt_counter;
        let asc_before = tracker.asc_pt_counter;
        let stage_label = milestone_display_label(&stage.milestone);

        append_set0_stage(
            &builder,
            &main_roots,
            &set0_rank,
            &schedule,
            stage,
            &mut tracker,
            &mut steps,
        );
        append_ws_stage(&builder, &schedule, stage, &mut tracker, &mut steps);
        append_asc_stage(
            &builder,
            &asc_roots,
            &asc_rank,
            stage,
            stage_label,
            &mut tracker,
            &mut steps,
        );

        let act_end = steps.len();
        if act_end >= act_start {
            acts.push(TreeProgressionAct {
                milestone: stage.milestone.clone(),
                label: stage_label.to_string(),
                level: stage.level,
                is_current: stage.milestone.eq_ignore_ascii_case(effective_milestone),
                start_step_index: act_start,
                end_step_index: act_end,
                points_added: tracker.main_pt_counter.saturating_sub(pts_before),
                asc_added: tracker.asc_pt_counter.saturating_sub(asc_before),
            });
        }
    }

    for (idx, step) in steps.iter_mut().enumerate() {
        step.step_index = idx + 1;
    }
    assign_cluster_names(&mut steps);

    match read_pick_provenance(&char_dir.join("spec.toml")) {
        Ok(Some(prov)) => {
            let why_map = plan_why_map(&prov, &res.graph, base_spec);
            for step in &mut steps {
                step.why = why_map.get(&step.node_id).cloned();
            }
        }
        Ok(None) => {}
        Err(err) => {
            tracing::warn!(
                char_dir = %char_dir.display(),
                error = %format!("{err:#}"),
                "failed to read spec.provenance.json; omitting why lines"
            );
        }
    }

    let live_allocated_count = if has_live {
        steps
            .iter()
            .filter(|s| s.action == "allocate" && s.live_done)
            .count()
    } else {
        0
    };
    let next_step_index = if has_live {
        steps.iter().find(|s| !s.live_done).map(|s| s.step_index)
    } else {
        None
    };

    Ok(TreeProgressionView {
        current_milestone: effective_milestone.to_string(),
        current_level,
        has_live_spec: has_live,
        total_points: tracker.main_pt_counter,
        total_ascendancy_points: tracker.asc_pt_counter,
        live_allocated_count,
        next_step_index,
        acts,
        steps,
    })
}

fn append_set0_stage(
    builder: &StepBuilder<'_>,
    main_roots: &BTreeSet<u32>,
    set0_rank: &HashMap<u32, usize>,
    schedule: &[PointSlot],
    stage: &StagedMilestoneView,
    tracker: &mut StageTracker,
    steps: &mut Vec<TreeProgressionStep>,
) {
    let stage_set0_set: BTreeSet<u32> = stage.set0.iter().copied().collect();
    let removed_set0: Vec<u32> = tracker
        .allocated_set0
        .difference(&stage_set0_set)
        .copied()
        .collect();
    for nid in removed_set0 {
        tracker.allocated_set0.remove(&nid);
        if builder.resolve(nid).is_none_or(|n| !n.is_free) {
            tracker.slot_cursor = tracker.slot_cursor.saturating_sub(1);
            tracker.main_pt_counter = tracker.main_pt_counter.saturating_sub(1);
        }
        steps.push(builder.build_step(
            nid,
            "set0",
            "respec",
            stage,
            None,
            StepSlotMeta {
                estimated_level: stage.level,
                source_kind: "respec".to_string(),
                source_label: "Respec".to_string(),
                short_badge: "↺".to_string(),
                quest_banner: None,
            },
        ));
    }

    let new_set0: BTreeSet<u32> = stage_set0_set
        .difference(&tracker.allocated_set0)
        .copied()
        .collect();
    let mut set0_roots = main_roots.clone();
    set0_roots.extend(tracker.allocated_set0.iter().copied());
    let ordered = order_connected_subset(builder.graph, &set0_roots, &new_set0, set0_rank);
    for nid in ordered {
        let is_free = builder.resolve(nid).is_some_and(|n| n.is_free);
        let (pt_num, meta) = if is_free {
            (
                None,
                StepSlotMeta {
                    estimated_level: stage.level,
                    source_kind: "extra".to_string(),
                    source_label: "Free".to_string(),
                    short_badge: "★".to_string(),
                    quest_banner: None,
                },
            )
        } else {
            let slot = tracker.take_slot(schedule, stage.level);
            tracker.main_pt_counter += 1;
            (
                Some(tracker.main_pt_counter),
                StepSlotMeta {
                    estimated_level: slot.estimated_level,
                    source_kind: slot.source_kind.to_string(),
                    source_label: slot.source_label,
                    short_badge: slot.short_badge,
                    quest_banner: slot.quest_banner,
                },
            )
        };
        tracker.allocated_set0.insert(nid);
        steps.push(builder.build_step(nid, "set0", "allocate", stage, pt_num, meta));
    }
}

fn append_ws_stage(
    builder: &StepBuilder<'_>,
    schedule: &[PointSlot],
    stage: &StagedMilestoneView,
    tracker: &mut StageTracker,
    steps: &mut Vec<TreeProgressionStep>,
) {
    let stage_ws_lists = [
        &stage.weapon_set_1,
        &stage.weapon_set_2,
        &stage.weapon_set_3,
    ];
    let mut ordered_ws_new: [Vec<u32>; 3] = Default::default();
    for ws_i in 0..3 {
        let stage_ws_set: BTreeSet<u32> = stage_ws_lists[ws_i].iter().copied().collect();
        let new_ws: BTreeSet<u32> = stage_ws_set
            .difference(&tracker.allocated_ws[ws_i])
            .copied()
            .collect();
        if new_ws.is_empty() {
            continue;
        }
        let mut ws_roots = tracker.allocated_set0.clone();
        ws_roots.extend(tracker.allocated_ws[ws_i].iter().copied());
        let bfs_rank = bfs_order_from_roots(builder.graph, &ws_roots, &new_ws);
        let ordered = order_connected_subset(builder.graph, &ws_roots, &new_ws, &bfs_rank);
        for &nid in &ordered {
            tracker.allocated_ws[ws_i].insert(nid);
        }
        ordered_ws_new[ws_i] = ordered;
    }

    let next_ws_max = tracker.allocated_ws[0]
        .len()
        .max(tracker.allocated_ws[1].len())
        .max(tracker.allocated_ws[2].len());
    let delta_ws = next_ws_max.saturating_sub(tracker.prev_ws_max);
    let mut ws_slots: Vec<(usize, PointSlot)> = Vec::with_capacity(delta_ws);
    for _ in 0..delta_ws {
        let slot = tracker.take_slot(schedule, stage.level);
        tracker.main_pt_counter += 1;
        ws_slots.push((tracker.main_pt_counter, slot));
    }
    tracker.prev_ws_max = next_ws_max;

    let ws_pools = ["ws1", "ws2", "ws3"];
    let ws_prefixes = ["WS1", "WS2", "WS3"];
    for ws_i in 0..3 {
        for (k, &nid) in ordered_ws_new[ws_i].iter().enumerate() {
            let slot_ref = ws_slots.get(k).or_else(|| ws_slots.last());
            let (pt_num, meta) = if let Some((pt, slot)) = slot_ref {
                let banner = (ws_i == 0).then(|| slot.quest_banner.clone()).flatten();
                (
                    Some(*pt),
                    StepSlotMeta {
                        estimated_level: slot.estimated_level,
                        source_kind: slot.source_kind.to_string(),
                        source_label: format!("{} · {}", ws_prefixes[ws_i], slot.source_label),
                        short_badge: format!("W{}", ws_i + 1),
                        quest_banner: banner,
                    },
                )
            } else {
                (
                    None,
                    StepSlotMeta {
                        estimated_level: stage.level,
                        source_kind: "quest".to_string(),
                        source_label: format!("{} #{}", ws_prefixes[ws_i], k + 1),
                        short_badge: format!("W{}", ws_i + 1),
                        quest_banner: None,
                    },
                )
            };
            let mut step = builder.build_step(nid, ws_pools[ws_i], "allocate", stage, pt_num, meta);
            let mut pairs = Vec::new();
            for other_i in 0..3 {
                if other_i == ws_i {
                    continue;
                }
                if let Some(&other_nid) = ordered_ws_new[other_i].get(k) {
                    let other_name = builder
                        .resolve(other_nid)
                        .map(|n| n.name.as_str())
                        .unwrap_or("Node");
                    pairs.push(format!("{}: {other_name}", ws_prefixes[other_i]));
                }
            }
            if !pairs.is_empty() {
                step.paired_with = Some(pairs.join(" · "));
            }
            steps.push(step);
        }
    }
}

fn append_asc_stage(
    builder: &StepBuilder<'_>,
    asc_roots: &BTreeSet<u32>,
    asc_rank: &HashMap<u32, usize>,
    stage: &StagedMilestoneView,
    stage_label: &str,
    tracker: &mut StageTracker,
    steps: &mut Vec<TreeProgressionStep>,
) {
    let stage_asc_set: BTreeSet<u32> = stage.ascendancy.iter().copied().collect();
    let new_asc: BTreeSet<u32> = stage_asc_set
        .difference(&tracker.allocated_asc)
        .copied()
        .collect();
    if new_asc.is_empty() {
        return;
    }
    let mut roots = asc_roots.clone();
    roots.extend(tracker.allocated_asc.iter().copied());
    let ordered = order_connected_subset(builder.graph, &roots, &new_asc, asc_rank);
    for nid in ordered {
        let is_free = builder
            .resolve(nid)
            .is_some_and(|n| n.is_free || n.is_multiple_choice_option);
        let (pt_num, meta) = if is_free {
            (
                None,
                StepSlotMeta {
                    estimated_level: stage.level,
                    source_kind: "ascendancy".to_string(),
                    source_label: "Asc Option".to_string(),
                    short_badge: "A".to_string(),
                    quest_banner: None,
                },
            )
        } else {
            tracker.asc_pt_counter += 1;
            let aslot = ascendancy_slot_for_point(tracker.asc_pt_counter, stage.level, stage_label);
            (
                Some(tracker.asc_pt_counter),
                StepSlotMeta {
                    estimated_level: aslot.estimated_level,
                    source_kind: "ascendancy".to_string(),
                    source_label: aslot.source_label,
                    short_badge: aslot.short_badge,
                    quest_banner: aslot.quest_banner,
                },
            )
        };
        tracker.allocated_asc.insert(nid);
        steps.push(builder.build_step(nid, "asc", "allocate", stage, pt_num, meta));
    }
}
