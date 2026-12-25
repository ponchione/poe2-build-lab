use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use anyhow::Result;

use crate::buildspec::{BuildSpec, milestone_display_label};
use crate::guardrails::types::collect_allocated_passives;
use crate::optimizer::{build_leveling_allocation_order, plan_why_map, read_pick_provenance};
use crate::tree::{EngineTreeGrants, PassiveGraph};

use super::api::{LoadedGameResources, StagedMilestoneView};
use super::tree_progression_schedule::{
    PointSlot, StageTracker, ascendancy_slot_for_point, bfs_order_from_roots, build_point_schedule,
    load_quest_point_grants, order_connected_subset,
};
use super::tree_progression_types::{StepBuilder, assign_cluster_names};

pub use super::tree_progression_types::{
    TreeProgressionAct, TreeProgressionStep, TreeProgressionView,
};

const WEAPON_SET_LABELS: [&str; 3] = ["WS1", "WS2", "WS3"];

/// Computes the canonical leveling order for Set 0 main-tree nodes, preserving an explicit
/// `spec.tree.allocation_order` prefix when present or synthesizing a cluster-first order.
pub fn resolve_set0_leveling_order(graph: &PassiveGraph, spec: &BuildSpec) -> Vec<u32> {
    let grants = EngineTreeGrants::infer_from_tree_with_strict(graph, spec, false);
    let pinned: BTreeSet<u32> = spec.tree.allocation_order.iter().copied().collect();
    build_leveling_allocation_order(
        graph,
        spec,
        &grants,
        &pinned,
        &spec.tree.allocation_order,
        &[],
    )
}

/// The explicit `spec.tree.allocation_order`, or the canonical leveling order without one.
pub(super) fn planned_set0_order(graph: &PassiveGraph, spec: &BuildSpec) -> Vec<u32> {
    if spec.tree.allocation_order.is_empty() {
        resolve_set0_leveling_order(graph, spec)
    } else {
        spec.tree.allocation_order.clone()
    }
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
    let live_spec = BuildSpec::from_file(&char_dir.join("live.toml")).ok();
    let live_nodes = live_spec
        .as_ref()
        .map(|live| collect_allocated_passives(live, None))
        .unwrap_or_default();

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
    let asc_info = res.graph.ascendancy(&base_spec.character.ascendancy);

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

    let mut prog = Progression {
        builder: StepBuilder {
            graph: &res.graph,
            spec: base_spec,
            cls_opt,
            asc_opt: asc_info.map(|a| a.id.as_str()),
            live_nodes: &live_nodes,
            has_live: live_spec.is_some(),
        },
        schedule,
        main_roots,
        set0_rank,
        asc_roots,
        asc_rank,
        tracker: StageTracker::default(),
        steps: Vec::new(),
    };
    let mut acts: Vec<TreeProgressionAct> = Vec::new();
    for stage in staged_milestones {
        let act_start = prog.steps.len() + 1;
        let pts_before = prog.tracker.main_pt_counter;
        let asc_before = prog.tracker.asc_pt_counter;

        prog.append_set0_stage(stage);
        prog.append_ws_stage(stage);
        prog.append_asc_stage(stage);

        let act_end = prog.steps.len();
        if act_end >= act_start {
            acts.push(TreeProgressionAct {
                milestone: stage.milestone.clone(),
                label: milestone_display_label(&stage.milestone).to_string(),
                level: stage.level,
                is_current: stage.milestone.eq_ignore_ascii_case(effective_milestone),
                start_step_index: act_start,
                end_step_index: act_end,
                points_added: prog.tracker.main_pt_counter.saturating_sub(pts_before),
                asc_added: prog.tracker.asc_pt_counter.saturating_sub(asc_before),
            });
        }
    }

    let Progression {
        tracker, mut steps, ..
    } = prog;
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

    let has_live_spec = live_spec.is_some();
    let live_allocated_count = steps
        .iter()
        .filter(|s| s.action == "allocate" && s.live_done)
        .count();
    let next_step = steps.iter().find(|s| has_live_spec && !s.live_done);
    let next_step_index = next_step.map(|s| s.step_index);

    Ok(TreeProgressionView {
        current_milestone: effective_milestone.to_string(),
        current_level,
        has_live_spec,
        total_points: tracker.main_pt_counter,
        total_ascendancy_points: tracker.asc_pt_counter,
        live_allocated_count,
        next_step_index,
        acts,
        steps,
    })
}

/// The steps built so far, with what each stage needs to order and label its new passives.
struct Progression<'a> {
    builder: StepBuilder<'a>,
    schedule: Vec<PointSlot>,
    main_roots: BTreeSet<u32>,
    set0_rank: HashMap<u32, usize>,
    asc_roots: BTreeSet<u32>,
    asc_rank: HashMap<u32, usize>,
    tracker: StageTracker,
    steps: Vec<TreeProgressionStep>,
}

impl Progression<'_> {
    /// Spends one main-tree point and returns its number and slot.
    fn spend_point(&mut self, stage: &StagedMilestoneView) -> (usize, PointSlot) {
        let slot = self.tracker.take_slot(&self.schedule, stage.level);
        self.tracker.main_pt_counter += 1;
        (self.tracker.main_pt_counter, slot)
    }

    fn append_set0_stage(&mut self, stage: &StagedMilestoneView) {
        let stage_set0: BTreeSet<u32> = stage.set0.iter().copied().collect();
        for nid in &self.tracker.allocated_set0 - &stage_set0 {
            self.tracker.allocated_set0.remove(&nid);
            if self.builder.resolve(nid).is_none_or(|n| !n.is_free) {
                self.tracker.slot_cursor = self.tracker.slot_cursor.saturating_sub(1);
                self.tracker.main_pt_counter = self.tracker.main_pt_counter.saturating_sub(1);
            }
            let slot = PointSlot::new(stage.level, "respec", "Respec", "↺");
            let step = self
                .builder
                .build_step(nid, "set0", "respec", stage, None, slot);
            self.steps.push(step);
        }

        let new_set0 = &stage_set0 - &self.tracker.allocated_set0;
        let roots = &self.main_roots | &self.tracker.allocated_set0;
        let graph = self.builder.graph;
        for nid in order_connected_subset(graph, &roots, &new_set0, &self.set0_rank) {
            let is_free = self.builder.resolve(nid).is_some_and(|n| n.is_free);
            let (pt_num, slot) = if is_free {
                (None, PointSlot::new(stage.level, "free", "Free", "★"))
            } else {
                let (pt_num, slot) = self.spend_point(stage);
                (Some(pt_num), slot)
            };
            self.tracker.allocated_set0.insert(nid);
            let step = self
                .builder
                .build_step(nid, "set0", "allocate", stage, pt_num, slot);
            self.steps.push(step);
        }
    }

    fn append_ws_stage(&mut self, stage: &StagedMilestoneView) {
        let stage_ws = [
            &stage.weapon_set_1,
            &stage.weapon_set_2,
            &stage.weapon_set_3,
        ];
        let graph = self.builder.graph;
        let mut ordered_new: [Vec<u32>; 3] = Default::default();
        for (ws, nodes) in stage_ws.into_iter().enumerate() {
            let allocated = &mut self.tracker.allocated_ws[ws];
            let new_ws = &nodes.iter().copied().collect::<BTreeSet<u32>>() - allocated;
            if new_ws.is_empty() {
                continue;
            }
            let roots = &self.tracker.allocated_set0 | allocated;
            let bfs_rank = bfs_order_from_roots(graph, &roots, &new_ws);
            ordered_new[ws] = order_connected_subset(graph, &roots, &new_ws, &bfs_rank);
            allocated.extend(&ordered_new[ws]);
        }

        let sizes = self.tracker.allocated_ws.iter().map(BTreeSet::len);
        let ws_max = sizes.max().unwrap_or(0);
        let spent: Vec<(usize, PointSlot)> = (self.tracker.prev_ws_max..ws_max)
            .map(|_| self.spend_point(stage))
            .collect();
        self.tracker.prev_ws_max = ws_max;

        for (ws, new_nodes) in ordered_new.iter().enumerate() {
            let label = WEAPON_SET_LABELS[ws];
            for (k, &nid) in new_nodes.iter().enumerate() {
                let badge = format!("W{}", ws + 1);
                let (pt_num, slot) = match spent.get(k).or(spent.last()) {
                    Some((pt_num, slot)) => {
                        let slot = PointSlot {
                            source_label: format!("{label} · {}", slot.source_label),
                            short_badge: badge,
                            quest_banner: slot.quest_banner.clone().filter(|_| ws == 0),
                            ..*slot
                        };
                        (Some(*pt_num), slot)
                    }
                    None => {
                        let source = format!("{label} #{}", k + 1);
                        (None, PointSlot::new(stage.level, "quest", source, badge))
                    }
                };
                let pool = label.to_ascii_lowercase();
                let mut step = self
                    .builder
                    .build_step(nid, &pool, "allocate", stage, pt_num, slot);
                let pairs: Vec<String> = (0..3)
                    .filter(|&other| other != ws)
                    .filter_map(|other| {
                        let node = self.builder.resolve(*ordered_new[other].get(k)?);
                        let name = node.map_or("Node", |n| n.name.as_str());
                        Some(format!("{}: {name}", WEAPON_SET_LABELS[other]))
                    })
                    .collect();
                step.paired_with = (!pairs.is_empty()).then(|| pairs.join(" · "));
                self.steps.push(step);
            }
        }
    }

    fn append_asc_stage(&mut self, stage: &StagedMilestoneView) {
        let stage_asc: BTreeSet<u32> = stage.ascendancy.iter().copied().collect();
        let new_asc = &stage_asc - &self.tracker.allocated_asc;
        let roots = &self.asc_roots | &self.tracker.allocated_asc;
        let graph = self.builder.graph;
        for nid in order_connected_subset(graph, &roots, &new_asc, &self.asc_rank) {
            let is_free = self
                .builder
                .resolve(nid)
                .is_some_and(|n| n.is_free || n.is_multiple_choice_option);
            let (pt_num, slot) = if is_free {
                let slot = PointSlot::new(stage.level, "ascendancy", "Asc Option", "A");
                (None, slot)
            } else {
                self.tracker.asc_pt_counter += 1;
                let pt_num = self.tracker.asc_pt_counter;
                let label = milestone_display_label(&stage.milestone);
                (
                    Some(pt_num),
                    ascendancy_slot_for_point(pt_num, stage.level, label),
                )
            };
            self.tracker.allocated_asc.insert(nid);
            let step = self
                .builder
                .build_step(nid, "asc", "allocate", stage, pt_num, slot);
            self.steps.push(step);
        }
    }
}
