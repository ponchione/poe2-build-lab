use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};

use crate::buildspec::{AttributeOverrides, BuildSpec, ItemSpec};
use crate::guardrails::{
    BenchmarkJewelTemplate, StarterGearProfileFile, primary_skill_group_for_ws,
};
use crate::pob::{AttributeChoice, DeltaNodeAdd, DeltaOverride, PobSupervisor};
use crate::tree::item_effects::collect_radius_allocatable_set0_nodes;
use crate::tree::steiner::normalize_tree_attributes;
use crate::tree::{EngineTreeGrants, PassiveGraph};

use super::greedy::{BossViewContext, GreedyFillConfig, finite_delta};
use super::greedy_fast::collect_connected_subset;
use super::greedy_frontier::find_nearest_unallocated_jewel_socket;
use super::greedy_search::{classify_candidate_tier, cmp_f64_desc_safe};
use super::objective::{
    ObjectiveFlags, ObjectiveMetrics, ObjectiveOutputs, evaluate_outputs_objective_fast,
};
use super::output_proj::objective_delta_opts;

/// Deterministic default generic attribute choice based on class base attributes.
pub(crate) fn default_attribute_for_class(
    graph: &PassiveGraph,
    class_name: &str,
) -> AttributeChoice {
    let Some(cls) = graph.class(class_name) else {
        return AttributeChoice::Strength;
    };
    if cls.base_int >= cls.base_str && cls.base_int >= cls.base_dex {
        AttributeChoice::Intelligence
    } else if cls.base_dex >= cls.base_str {
        AttributeChoice::Dexterity
    } else {
        AttributeChoice::Strength
    }
}

pub(crate) fn fallback_attribute_for_class_name(
    graph: Option<&PassiveGraph>,
    class_name: &str,
) -> AttributeChoice {
    if let Some(g) = graph {
        return default_attribute_for_class(g, class_name);
    }
    match class_name.to_ascii_lowercase().as_str() {
        "witch" | "sorceress" | "druid" => AttributeChoice::Intelligence,
        "ranger" | "huntress" | "monk" | "shadow" => AttributeChoice::Dexterity,
        _ => AttributeChoice::Strength,
    }
}

/// Ensures every allocated `isGenericAttribute` node in `spec` has a single deterministic choice
/// and removes any stale attribute entries for unallocated nodes.
pub(crate) fn normalize_generic_attributes(graph: &PassiveGraph, spec: &mut BuildSpec) {
    let alloc: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .chain(spec.tree.weapon_set_1.iter())
        .chain(spec.tree.weapon_set_2.iter())
        .chain(spec.tree.weapon_set_3.iter())
        .copied()
        .collect();
    spec.tree.attributes =
        normalize_tree_attributes(graph, &spec.character.class, &alloc, &spec.tree.attributes);
}

/// Assigns Str/Dex/Int to each generic attribute travel node in `generic_nodes` by greedily
/// satisfying `base_metrics` attribute deficits (assuming +5 per travel node) and falling back
/// to `fallback` once deficits are satisfied (H19).
pub(crate) fn assign_deficit_attributes(
    generic_nodes: &[u32],
    str_deficit: f64,
    dex_deficit: f64,
    int_deficit: f64,
    fallback: AttributeChoice,
) -> BTreeMap<u32, AttributeChoice> {
    let mut out = BTreeMap::new();
    let (mut rem_str, mut rem_dex, mut rem_int) = (
        str_deficit.max(0.0),
        dex_deficit.max(0.0),
        int_deficit.max(0.0),
    );
    for &nid in generic_nodes {
        let choice = if rem_str > 1e-6 || rem_dex > 1e-6 || rem_int > 1e-6 {
            if rem_str >= rem_dex && rem_str >= rem_int {
                rem_str = (rem_str - 5.0).max(0.0);
                AttributeChoice::Strength
            } else if rem_dex >= rem_int {
                rem_dex = (rem_dex - 5.0).max(0.0);
                AttributeChoice::Dexterity
            } else {
                rem_int = (rem_int - 5.0).max(0.0);
                AttributeChoice::Intelligence
            }
        } else {
            fallback
        };
        out.insert(nid, choice);
    }
    out
}

pub(crate) fn set_generic_attribute_choice(
    attrs: &mut AttributeOverrides,
    nid: u32,
    choice: AttributeChoice,
) {
    attrs.str.retain(|&id| id != nid);
    attrs.dex.retain(|&id| id != nid);
    attrs.int.retain(|&id| id != nid);
    match choice {
        AttributeChoice::Strength => attrs.str.push(nid),
        AttributeChoice::Dexterity => attrs.dex.push(nid),
        AttributeChoice::Intelligence => attrs.int.push(nid),
    }
}

pub(crate) struct JewelProbeEnv<'a> {
    pub(crate) graph: &'a PassiveGraph,
    pub(crate) spec: &'a BuildSpec,
    pub(crate) engine_grants: &'a EngineTreeGrants,
    pub(crate) boss_ctx: &'a BossViewContext<'a>,
    pub(crate) starter_profiles: &'a StarterGearProfileFile,
    pub(crate) base_metrics: &'a ObjectiveMetrics,
    pub(crate) include_minion: bool,
    pub(crate) config: &'a GreedyFillConfig,
}

pub(crate) fn select_fixed_benchmark_jewel(
    env: &JewelProbeEnv<'_>,
    sup: &mut PobSupervisor,
) -> Result<(BenchmarkJewelTemplate, usize)> {
    let (graph, spec, starter_profiles, base_metrics, config) = (
        env.graph,
        env.spec,
        env.starter_profiles,
        env.base_metrics,
        env.config,
    );
    if let Some(ref explicit) = config.benchmark_jewel {
        let j = starter_profiles
            .benchmark_jewel_for_base(explicit)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "profiles/starter_gear.toml has no benchmark jewel matching '{explicit}'"
                )
            })?;
        return Ok((j.clone(), 0));
    }
    if starter_profiles.benchmark_jewels.is_empty() {
        bail!("profiles/starter_gear.toml defines no benchmark_jewels");
    }

    if let Some(socket_id) =
        find_nearest_unallocated_jewel_socket(graph, spec, env.engine_grants, &config.blocked_nodes)
    {
        let primary_ws = spec.character.weapon_set.clamp(1, 3);
        let primary_group = primary_skill_group_for_ws(spec, primary_ws);
        let jewel_list: Vec<(&String, &BenchmarkJewelTemplate)> =
            starter_profiles.benchmark_jewels.iter().collect();
        let overrides: Vec<DeltaOverride> = jewel_list
            .iter()
            .map(|(_, j)| DeltaOverride {
                add_nodes: Some(vec![DeltaNodeAdd::global(socket_id)]),
                rep_slot_name: Some(format!("Jewel {socket_id}")),
                rep_item_raw: Some(j.raw.trim().to_string()),
                weapon_set: Some(primary_ws),
                main_socket_group: Some(primary_group),
                use_full_dps: Some(true),
                ..Default::default()
            })
            .collect();

        let probe_count = overrides.len();
        let results = sup
            .delta_with_options(&overrides, &objective_delta_opts(env.include_minion, false))
            .context("failed to probe benchmark rare jewels from starter_gear.toml")?;

        let mut best_idx = 0usize;
        let mut best_key: Option<(u8, f64, f64, f64)> = None;
        for (idx, delta_res) in results.iter().enumerate() {
            let m = evaluate_outputs_objective_fast(
                spec,
                env.boss_ctx.profile,
                env.boss_ctx.floors,
                env.boss_ctx.keys,
                ObjectiveOutputs::from_delta(delta_res),
                ObjectiveFlags {
                    clear_primary_dps_none: (spec.objective.clear_dps_floor > 0.0)
                        .then_some(base_metrics.clear_primary_dps),
                    has_claimed_mana_sustain: env.boss_ctx.has_claimed_mana,
                    has_claimed_life_sustain: env.boss_ctx.has_claimed_life,
                    keys_validated: true,
                },
            )?;
            let br = base_metrics.barrier_violation - m.barrier_violation;
            let dps = finite_delta(m.boss_full_dps, base_metrics.boss_full_dps);
            let ehp = finite_delta(m.total_ehp, base_metrics.total_ehp);
            let cand_key = (
                classify_candidate_tier(base_metrics, &m, br, dps, ehp),
                br,
                dps,
                ehp,
            );
            if best_key.is_none_or(|prev| {
                cand_key
                    .0
                    .cmp(&prev.0)
                    .then_with(|| cmp_f64_desc_safe(cand_key.1, prev.1))
                    .then_with(|| cmp_f64_desc_safe(cand_key.2, prev.2))
                    .then_with(|| cmp_f64_desc_safe(cand_key.3, prev.3))
                    == Ordering::Greater
            }) {
                best_key = Some(cand_key);
                best_idx = idx;
            }
        }
        if best_key.is_some_and(|(tier, _, _, _)| tier > 0) {
            return Ok((jewel_list[best_idx].1.clone(), probe_count));
        }
        return Ok((
            fallback_benchmark_jewel_for_class(graph, &spec.character.class, starter_profiles)?,
            probe_count,
        ));
    }

    Ok((
        fallback_benchmark_jewel_for_class(graph, &spec.character.class, starter_profiles)?,
        0,
    ))
}

fn fallback_benchmark_jewel_for_class(
    graph: &PassiveGraph,
    class_name: &str,
    starter_profiles: &StarterGearProfileFile,
) -> Result<BenchmarkJewelTemplate> {
    let key = match default_attribute_for_class(graph, class_name) {
        AttributeChoice::Strength => "ruby",
        AttributeChoice::Dexterity => "emerald",
        AttributeChoice::Intelligence => "sapphire",
    };
    starter_profiles
        .benchmark_jewel_for_base(key)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("starter_gear.toml missing benchmark jewel '{key}'"))
}

pub(crate) fn slot_benchmark_jewel(
    spec: &mut BuildSpec,
    socket_id: u32,
    bench_jewel: &BenchmarkJewelTemplate,
) {
    let base_key = format!("benchmark-jewel-{socket_id}");
    let mut item_key = base_key.clone();
    let mut suffix = 2u32;
    while spec.items.iter().any(|it| it.key == item_key) {
        item_key = format!("{base_key}-{suffix}");
        suffix += 1;
    }
    spec.items.push(ItemSpec {
        key: item_key.clone(),
        slot: None,
        raw: bench_jewel.raw.trim().to_string(),
        active: false,
        note: Some(format!(
            "Fixed benchmark rare jewel ({}) from profiles/starter_gear.toml",
            bench_jewel.base_name
        )),
        variant: None,
        variant_alts: Vec::new(),
        build_enabler: false,
        mod_ranges: BTreeMap::new(),
    });
    spec.tree.jewels.insert(socket_id, item_key);
}

#[derive(Debug, Clone)]
pub(crate) struct RemovableBranch {
    pub(crate) root_node_id: u32,
    pub(crate) node_ids: Vec<u32>,
    pub(crate) point_cost: u32,
}

pub(crate) fn enumerate_removable_set0_branches(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    grants: &EngineTreeGrants,
    protected_nodes: &BTreeSet<u32>,
    max_branch_size: usize,
) -> Vec<RemovableBranch> {
    let Some(class_info) = graph.class(&spec.character.class) else {
        return Vec::new();
    };
    let ws_non_zero: BTreeSet<u32> = spec
        .tree
        .weapon_set_1
        .iter()
        .chain(spec.tree.weapon_set_2.iter())
        .chain(spec.tree.weapon_set_3.iter())
        .copied()
        .collect();
    let set0_main: BTreeSet<u32> = spec
        .tree
        .nodes
        .iter()
        .copied()
        .filter(|&nid| {
            !ws_non_zero.contains(&nid)
                && graph.node(nid).is_some_and(|n| {
                    n.ascendancy_id.is_none() && !n.is_start_node() && !n.is_blighted
                })
        })
        .collect();
    let main_roots: BTreeSet<u32> = graph
        .main_roots(
            class_info.start_node_id,
            &grants.alternate_class_start_nodes,
        )
        .into_iter()
        .collect();
    let conn = collect_connected_subset(graph, &main_roots, &set0_main);
    let unconn_ids: BTreeSet<u32> = set0_main.difference(&conn).copied().collect();
    let all_alloc_and_roots: BTreeSet<u32> = main_roots
        .iter()
        .chain(spec.tree.nodes.iter())
        .chain(ws_non_zero.iter())
        .copied()
        .collect();

    let mut protected = protected_nodes.clone();
    for &nid in &set0_main {
        let Some(n) = graph.node(nid) else { continue };
        let enables_unconn_radius =
            !unconn_ids.is_empty() && (n.is_keystone || n.is_jewel_socket) && {
                let mut set0_wo = set0_main.clone();
                set0_wo.remove(&nid);
                let mut all_wo = all_alloc_and_roots.clone();
                all_wo.remove(&nid);
                let rad_wo = collect_radius_allocatable_set0_nodes(graph, spec, &set0_wo, &all_wo);
                unconn_ids.iter().any(|u| !rad_wo.contains(u))
            };
        if n.grants_additional_weapon_set
            || !n.alternate_class_starts.is_empty()
            || n.passive_points_granted != 0
            || n.granted_passive_points > 0
            || n.weapon_passive_points_granted > 0
            || n.allocate_from_keystone_radius_index.is_some()
            || n.is_multiple_choice
            || n.is_multiple_choice_option
            || n.is_multiple_choice_variant
            || enables_unconn_radius
        {
            protected.insert(nid);
        }
    }

    crate::tree::weapon_set::enumerate_removable_set0_branches(
        graph,
        spec,
        grants,
        &protected,
        max_branch_size,
    )
    .into_iter()
    .map(|(root_node_id, node_ids, point_cost)| RemovableBranch {
        root_node_id,
        node_ids,
        point_cost,
    })
    .collect()
}

pub(crate) fn apply_branch_removal(
    graph: &PassiveGraph,
    spec: &mut BuildSpec,
    remove_ids: &[u32],
    initial_user_jewels: &BTreeSet<u32>,
    bench_sockets: &mut Vec<u32>,
) {
    let rem_set: BTreeSet<u32> = remove_ids.iter().copied().collect();
    spec.tree.nodes.retain(|id| !rem_set.contains(id));
    let mut removed_item_keys: BTreeSet<String> = BTreeSet::new();
    for &sid in &rem_set {
        if !initial_user_jewels.contains(&sid)
            && let Some(key) = spec.tree.jewels.remove(&sid)
        {
            removed_item_keys.insert(key);
        }
    }
    if !removed_item_keys.is_empty() {
        spec.items.retain(|it| !removed_item_keys.contains(&it.key));
        bench_sockets.retain(|sid| !rem_set.contains(sid));
    }
    normalize_generic_attributes(graph, spec);
}

pub(crate) fn eval_branch_removals(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    boss_ctx: &BossViewContext<'_>,
    include_minion: bool,
    base_metrics: &ObjectiveMetrics,
    branches: &[RemovableBranch],
) -> Result<(Vec<ObjectiveMetrics>, usize)> {
    if branches.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let primary_ws = spec.character.weapon_set.clamp(1, 3);
    let primary_group = primary_skill_group_for_ws(spec, primary_ws);
    let overrides: Vec<DeltaOverride> = branches
        .iter()
        .map(|b| DeltaOverride {
            remove_nodes: Some(b.node_ids.clone()),
            weapon_set: Some(primary_ws),
            main_socket_group: Some(primary_group),
            use_full_dps: Some(true),
            ..Default::default()
        })
        .collect();
    let eval_count = overrides.len();
    let results = sup
        .delta_with_options(&overrides, &objective_delta_opts(include_minion, false))
        .context("Tier A delta batch failed during branch removal evaluation")?;
    let mut out = Vec::with_capacity(results.len());
    for res in &results {
        out.push(evaluate_outputs_objective_fast(
            spec,
            boss_ctx.profile,
            boss_ctx.floors,
            boss_ctx.keys,
            ObjectiveOutputs::from_delta(res),
            ObjectiveFlags {
                clear_primary_dps_none: (spec.objective.clear_dps_floor > 0.0)
                    .then_some(base_metrics.clear_primary_dps),
                has_claimed_mana_sustain: boss_ctx.has_claimed_mana,
                has_claimed_life_sustain: boss_ctx.has_claimed_life,
                keys_validated: true,
            },
        )?);
    }
    Ok((out, eval_count))
}
