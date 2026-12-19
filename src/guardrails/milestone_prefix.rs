use std::collections::BTreeSet;

use anyhow::{Result, bail};

use crate::buildspec::{BuildSpec, QUEST_REWARD_PASSIVE_ACTS};
use crate::db::{ExportIndex, IndexDb};
use crate::tree::{EngineTreeGrants, PassiveGraph};

use super::db_cache::GuardrailDbCache;
use super::milestone_tree::{
    select_ascendancy_prefix, select_main_set0_prefix, select_weapon_set_prefix,
};
use super::{GuardrailProfile, MilestoneProfile, StarterGearProfileFile, generate_starter_build};

#[derive(Debug, Clone, Copy)]
pub(crate) struct DerivePrefixOptions {
    pub(crate) level_override: Option<u8>,
    pub(crate) derive_tree: bool,
    pub(crate) derive_skills: bool,
    pub(crate) derive_items: bool,
}

impl DerivePrefixOptions {
    pub(crate) fn all() -> Self {
        Self {
            level_override: None,
            derive_tree: true,
            derive_skills: true,
            derive_items: true,
        }
    }

    pub(crate) fn tree_only(level_override: Option<u8>) -> Self {
        Self {
            level_override,
            derive_tree: true,
            derive_skills: false,
            derive_items: false,
        }
    }
}

/// Derive a legal, connected prefix [`BuildSpec`] for an earlier milestone.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_derived_prefix_spec_with_options(
    target_spec: &BuildSpec,
    milestone: &MilestoneProfile,
    guardrail_profile: Option<&GuardrailProfile>,
    starter_profiles: Option<&StarterGearProfileFile>,
    graph: &PassiveGraph,
    index: Option<&ExportIndex>,
    db: Option<&IndexDb>,
    strict_ws_pool: bool,
    opts: DerivePrefixOptions,
) -> Result<BuildSpec> {
    let mut derived = target_spec.clone();
    derived.meta.milestone = milestone.name.clone();
    derived.character.level = opts
        .level_override
        .unwrap_or_else(|| milestone.level.min(target_spec.character.level))
        .max(1);

    milestone
        .to_milestone_context()
        .strip_milestone_owned_config(&mut derived.config);

    let Some(class_info) = graph.class(&derived.character.class) else {
        bail!(
            "cannot derive milestone prefix for unknown class '{}'",
            derived.character.class
        );
    };
    let asc_info = if derived.character.ascendancy.is_empty() {
        None
    } else {
        graph
            .ascendancy(&derived.character.ascendancy)
            .filter(|a| a.class_name == class_info.name)
    };

    let grants = if opts.derive_tree {
        let asc_cap = u32::from(milestone.ascendancy_points.min(8));
        let (kept_asc, allocated_asc) = if let Some(asc) = asc_info
            && asc_cap > 0
        {
            select_ascendancy_prefix(
                graph,
                target_spec,
                &class_info.name,
                asc.id.as_str(),
                asc.start_node_id,
                asc_cap,
            )
        } else {
            (Vec::new(), BTreeSet::new())
        };

        let mut asc_probe = derived.clone();
        asc_probe.tree.nodes = kept_asc.clone();
        asc_probe.tree.weapon_set_1.clear();
        asc_probe.tree.weapon_set_2.clear();
        asc_probe.tree.weapon_set_3.clear();
        asc_probe
            .tree
            .variants
            .retain(|nid, _| allocated_asc.contains(nid));
        let grants =
            EngineTreeGrants::infer_from_tree_with_strict(graph, &asc_probe, strict_ws_pool);

        let level = u32::from(derived.character.level);
        let q = u32::from(milestone.quest_weapon_set_points);
        let e = grants.extra_points;
        let c = grants.passive_points_to_weapon_set_points;
        let total_cap = level.saturating_sub(1) + q + e;
        let ws_cap = q + c;
        let set0_cap = if strict_ws_pool {
            level.saturating_sub(1) + e
        } else {
            total_cap
        };

        let mut main_roots = vec![class_info.start_node_id];
        for &alt in &grants.alternate_class_start_nodes {
            if !main_roots.contains(&alt) {
                main_roots.push(alt);
            }
        }

        let asc_ids = asc_info.map(|a| (a.id.as_str(), a.base_ascendancy_id.as_str()));
        let (kept_set0, allocated_set0, set0_used) = select_main_set0_prefix(
            graph,
            target_spec,
            &main_roots,
            &allocated_asc,
            asc_ids,
            set0_cap,
        );

        let max_ws_points = ws_cap.min(total_cap.saturating_sub(set0_used));

        let kept_ws1 = select_weapon_set_prefix(
            graph,
            target_spec,
            &target_spec.tree.weapon_set_1,
            &allocated_set0,
            &allocated_asc,
            asc_ids,
            max_ws_points,
        );
        let kept_ws2 = select_weapon_set_prefix(
            graph,
            target_spec,
            &target_spec.tree.weapon_set_2,
            &allocated_set0,
            &allocated_asc,
            asc_ids,
            max_ws_points,
        );
        let kept_ws3 = if grants.additional_weapon_set {
            select_weapon_set_prefix(
                graph,
                target_spec,
                &target_spec.tree.weapon_set_3,
                &allocated_set0,
                &allocated_asc,
                asc_ids,
                max_ws_points,
            )
        } else {
            Vec::new()
        };

        let mut combined_set0 = kept_set0;
        let db_quest_nodes = db.map(GuardrailDbCache::load_or_cached).transpose()?;
        for &nid in &target_spec.tree.nodes {
            if !combined_set0.contains(&nid)
                && graph
                    .node(nid)
                    .is_some_and(|n| n.is_free && n.ascendancy_id.is_none())
            {
                let quest_act = match db_quest_nodes.as_deref() {
                    Some(cache) => cache.quest_reward_nodes.get(&nid).map(|q| q.act),
                    None => QUEST_REWARD_PASSIVE_ACTS
                        .iter()
                        .find(|&&(_, id)| id == nid)
                        .map(|&(act, _)| act),
                };
                if quest_act.is_some_and(|act| act <= milestone.act) {
                    combined_set0.push(nid);
                }
            }
        }
        combined_set0.extend(kept_asc);

        let all_allocated: BTreeSet<u32> = combined_set0
            .iter()
            .chain(kept_ws1.iter())
            .chain(kept_ws2.iter())
            .chain(kept_ws3.iter())
            .copied()
            .collect();

        derived.tree.nodes = combined_set0;
        derived.tree.weapon_set_1 = kept_ws1;
        derived.tree.weapon_set_2 = kept_ws2;
        derived.tree.weapon_set_3 = kept_ws3;
        derived
            .tree
            .attributes
            .str
            .retain(|nid| all_allocated.contains(nid));
        derived
            .tree
            .attributes
            .dex
            .retain(|nid| all_allocated.contains(nid));
        derived
            .tree
            .attributes
            .int
            .retain(|nid| all_allocated.contains(nid));
        derived
            .tree
            .attributes
            .other
            .retain(|nid, _| all_allocated.contains(nid));
        derived
            .tree
            .variants
            .retain(|nid, _| all_allocated.contains(nid));
        derived.tree.jewels.retain(|nid, _| {
            all_allocated.contains(nid) || graph.node(*nid).is_some_and(|n| n.is_blighted)
        });
        derived
            .tree
            .required
            .retain(|nid| all_allocated.contains(nid));
        derived
            .tree
            .allocation_order
            .retain(|nid| allocated_set0.contains(nid));
        derived
            .tree
            .mastery_effects
            .retain(|nid, _| all_allocated.contains(nid));

        if derived.character.weapon_set == 3 && !grants.additional_weapon_set {
            derived.character.weapon_set = 1;
        }
        grants
    } else {
        EngineTreeGrants::infer_from_tree_with_strict(graph, &derived, strict_ws_pool)
    };

    if opts.derive_skills {
        let max_gem_level = milestone.max_gem_level.max(1);
        let max_supports = milestone.max_support_gems as usize;
        let act_filter = milestone.to_act_filter();

        for group in &mut derived.skills {
            if !grants.additional_weapon_set {
                let had_sets = !group.sets.is_empty();
                group.sets.retain(|&s| s != 3);
                if had_sets && group.sets.is_empty() {
                    group.enabled = false;
                    group.sets.push(1);
                }
            }

            let mut kept_supports = 0usize;
            let mut filtered_gems = Vec::with_capacity(group.gems.len());
            for mut gem in group.gems.drain(..) {
                let support_info = lookup_support_gate_info(&gem.id, index, db)?;
                if let Some((tier, is_lineage)) = support_info
                    && gem.enabled
                {
                    if !act_filter.allows_support_tier(tier, is_lineage)
                        || kept_supports >= max_supports
                    {
                        continue;
                    }
                    kept_supports += 1;
                }
                gem.level = gem.level.min(max_gem_level);
                filtered_gems.push(gem);
            }
            group.gems = filtered_gems;
        }

        let cur_group_ok = derived
            .skills
            .get(derived.character.main_socket_group.saturating_sub(1) as usize)
            .is_some_and(|g| g.enabled && !g.gems.is_empty());
        if !cur_group_ok
            && let Some((idx, _)) = derived
                .skills
                .iter()
                .enumerate()
                .find(|(_, g)| g.enabled && !g.gems.is_empty())
        {
            derived.character.main_socket_group = (idx + 1) as u32;
        }
    }

    if opts.derive_items {
        let kept_jewel_keys: BTreeSet<String> = derived.tree.jewels.values().cloned().collect();
        derived.items.retain(|it| {
            if let Some(slot) = it.slot.as_deref() {
                let lower = slot.trim().to_ascii_lowercase();
                grants.additional_weapon_set || !lower.contains("set 3")
            } else {
                kept_jewel_keys.contains(&it.key)
            }
        });

        if !derived.items.is_empty() {
            let gp = guardrail_profile
                .ok_or_else(|| anyhow::anyhow!("guardrail_profile required for derive_items"))?;
            let sp = starter_profiles
                .ok_or_else(|| anyhow::anyhow!("starter_profiles required for derive_items"))?;
            let db_ref = db.ok_or_else(|| anyhow::anyhow!("db required for derive_items"))?;
            let generated = generate_starter_build(&derived, milestone, gp, sp, db_ref)?;
            derived.items = generated.starter_spec.items;
            derived.runes = generated.starter_spec.runes;
            derived.uptime_claims = generated.starter_spec.uptime_claims;
        } else {
            derived.runes.clear();
        }

        let kept_item_keys: BTreeSet<&str> = derived.items.iter().map(|i| i.key.as_str()).collect();
        derived.answers.retain(|ans| {
            if let Some(ref item_key) = ans.item {
                kept_item_keys.contains(item_key.as_str())
            } else {
                true
            }
        });
    }

    Ok(derived)
}

fn lookup_support_gate_info(
    gem_id: &str,
    index: Option<&ExportIndex>,
    db: Option<&IndexDb>,
) -> Result<Option<(Option<f64>, bool)>> {
    use rusqlite::OptionalExtension;

    if let Some(db_ref) = db {
        let mut stmt = db_ref.connection().prepare_cached(
            "SELECT kind, json_extract(json, '$.tier'), json_extract(json, '$.is_lineage') FROM entities \
             WHERE kind IN ('gem', 'support') AND (id = ?1 OR pob_id = ?1) LIMIT 1",
        )?;
        if let Some((kind, tier, is_lin)) = stmt
            .query_row([gem_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<f64>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                ))
            })
            .optional()?
        {
            return Ok((kind == "support").then_some((tier, is_lin.unwrap_or(0) != 0)));
        }
    }
    if let Some(idx) = index
        && idx.resolve_gem(gem_id).is_some_and(|rec| rec.is_support)
    {
        return Ok(Some((None, false)));
    }
    Ok(None)
}
