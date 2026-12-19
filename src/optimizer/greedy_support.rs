use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};

use crate::buildspec::{AttributeOverrides, BuildSpec, ItemSpec};
use crate::guardrails::{
    BenchmarkJewelTemplate, StarterGearProfileFile, primary_skill_group_for_ws,
};
use crate::pob::{AttributeChoice, DeltaNodeAdd, DeltaOverride, PobSupervisor};
use crate::tree::{EngineTreeGrants, PassiveGraph, PassiveNode};

use super::greedy::{BossViewContext, GreedyFillConfig, finite_delta};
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
    let mut alloc: BTreeSet<u32> = BTreeSet::new();
    alloc.extend(spec.tree.nodes.iter().copied());
    alloc.extend(spec.tree.weapon_set_1.iter().copied());
    alloc.extend(spec.tree.weapon_set_2.iter().copied());
    alloc.extend(spec.tree.weapon_set_3.iter().copied());

    let mut str_set: BTreeSet<u32> = spec
        .tree
        .attributes
        .str
        .iter()
        .copied()
        .filter(|id| alloc.contains(id) && graph.node(*id).is_some_and(|n| n.is_generic_attribute))
        .collect();
    let mut dex_set: BTreeSet<u32> = spec
        .tree
        .attributes
        .dex
        .iter()
        .copied()
        .filter(|id| {
            alloc.contains(id)
                && !str_set.contains(id)
                && graph.node(*id).is_some_and(|n| n.is_generic_attribute)
        })
        .collect();
    let mut int_set: BTreeSet<u32> = spec
        .tree
        .attributes
        .int
        .iter()
        .copied()
        .filter(|id| {
            alloc.contains(id)
                && !str_set.contains(id)
                && !dex_set.contains(id)
                && graph.node(*id).is_some_and(|n| n.is_generic_attribute)
        })
        .collect();

    let default_attr = default_attribute_for_class(graph, &spec.character.class);
    for &nid in &alloc {
        if graph.node(nid).is_some_and(|n| n.is_generic_attribute)
            && !str_set.contains(&nid)
            && !dex_set.contains(&nid)
            && !int_set.contains(&nid)
        {
            match default_attr {
                AttributeChoice::Strength => {
                    str_set.insert(nid);
                }
                AttributeChoice::Dexterity => {
                    dex_set.insert(nid);
                }
                AttributeChoice::Intelligence => {
                    int_set.insert(nid);
                }
            }
        }
    }

    let mut other = BTreeMap::new();
    for (nid, dn) in &spec.tree.attributes.other {
        if alloc.contains(nid) {
            other.insert(*nid, dn.clone());
            str_set.remove(nid);
            dex_set.remove(nid);
            int_set.remove(nid);
        }
    }
    spec.tree.attributes = AttributeOverrides {
        str: str_set.into_iter().collect(),
        dex: dex_set.into_iter().collect(),
        int: int_set.into_iter().collect(),
        other,
    };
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
    let mut rem_str = str_deficit.max(0.0);
    let mut rem_dex = dex_deficit.max(0.0);
    let mut rem_int = int_deficit.max(0.0);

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

    let probe_socket = find_nearest_unallocated_jewel_socket(
        graph,
        spec,
        env.engine_grants,
        &config.blocked_nodes,
    );

    if let Some(socket_id) = probe_socket {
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
                ObjectiveOutputs {
                    outputs: &delta_res.outputs,
                    non_finite: &delta_res.non_finite_outputs,
                    minion_outputs: delta_res.minion_outputs.as_ref(),
                },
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
            let tier = classify_candidate_tier(base_metrics, &m, br, dps, ehp);
            let cand_key = (tier, br, dps, ehp);

            if best_key.is_none_or(|prev| compare_probe_keys(cand_key, prev) == Ordering::Greater) {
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

fn compare_probe_keys(a: (u8, f64, f64, f64), b: (u8, f64, f64, f64)) -> Ordering {
    a.0.cmp(&b.0)
        .then_with(|| cmp_f64_desc_safe(a.1, b.1))
        .then_with(|| cmp_f64_desc_safe(a.2, b.2))
        .then_with(|| cmp_f64_desc_safe(a.3, b.3))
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

pub(crate) fn reconcile_allocation_order(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    grants: &EngineTreeGrants,
    initial_nodes: &BTreeSet<u32>,
    preferred: &[u32],
) -> Vec<u32> {
    let ws_non_zero: BTreeSet<u32> = spec
        .tree
        .weapon_set_1
        .iter()
        .chain(&spec.tree.weapon_set_2)
        .chain(&spec.tree.weapon_set_3)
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
    let mut frontier: BTreeSet<u32> = BTreeSet::new();
    if let Some(cls) = graph.class(&spec.character.class) {
        frontier.insert(cls.start_node_id);
    }
    for &alt in &grants.alternate_class_start_nodes {
        if graph.node(alt).is_some_and(PassiveNode::is_class_start) {
            frontier.insert(alt);
        }
    }
    let kept_initial: BTreeSet<u32> = initial_nodes
        .iter()
        .copied()
        .filter(|id| set0_main.contains(id))
        .collect();
    let conn_initial =
        super::greedy_fast::collect_connected_subset(graph, &frontier, &kept_initial);
    frontier.extend(conn_initial);

    let mut remaining: Vec<u32> = Vec::new();
    let mut seen: BTreeSet<u32> = kept_initial;
    for &id in preferred {
        if set0_main.contains(&id) && seen.insert(id) {
            remaining.push(id);
        }
    }
    for &id in &set0_main {
        if seen.insert(id) {
            remaining.push(id);
        }
    }
    let mut ordered = Vec::with_capacity(remaining.len());
    while !remaining.is_empty() {
        let picked = remaining.iter().position(|&nid| {
            graph
                .neighbors(nid)
                .iter()
                .any(|nbr| frontier.contains(nbr))
        });
        let idx = picked.unwrap_or(0);
        let nid = remaining.remove(idx);
        if picked.is_some() {
            frontier.insert(nid);
        }
        ordered.push(nid);
    }
    ordered
}
