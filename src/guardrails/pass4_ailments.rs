use anyhow::Result;

use crate::buildspec::{AilmentAnswer, BuildSpec, ItemSpec};
use crate::db::IndexDb;
use crate::tree::PassiveGraph;

use super::ailment_match::{
    clean_stat_for_match, collect_item_stat_lines, line_has_ailment_threshold,
    line_mitigates_ailment, load_item_db_lines, verify_enabled_gem_with_ailment,
};
use super::pass4_survivability::AilmentAnswerCheck;
use super::types::{
    collect_allocated_passives, is_item_equipped_or_socketed, parse_charm_slot_index,
    resolve_ascendancy_id, strip_canonical_entity_prefix,
};

pub(crate) struct EngineAilmentStats {
    pub chaos_inoculation: bool,
    pub life: f64,
    pub energy_shield: f64,
    pub stun_avoid: f64,
    pub stun_threshold: f64,
    pub ailment_threshold: f64,
    pub freeze_avoid: f64,
    pub bleed_avoid: f64,
    pub poison_avoid: f64,
    pub shock_avoid: f64,
    pub ignite_avoid: f64,
    pub chill_avoid: f64,
    pub curse_avoid: f64,
}

pub(crate) fn verify_ailment_answer(
    ailment: &str,
    spec: &BuildSpec,
    stats: &EngineAilmentStats,
    graph: &PassiveGraph,
    db: &IndexDb,
) -> Result<AilmentAnswerCheck> {
    let ail = ailment.trim().to_ascii_lowercase();

    match ail.as_str() {
        "freeze" if stats.freeze_avoid >= 100.0 => {
            return Ok(engine_immune(
                ailment,
                format!("FreezeAvoidChance = {:.0}%", stats.freeze_avoid),
            ));
        }
        "bleed" | "bleeding" if stats.bleed_avoid >= 100.0 || stats.chaos_inoculation => {
            let reason = if stats.chaos_inoculation {
                "Chaos Inoculation grants Bleeding immunity in PoE 2 1.0".to_string()
            } else {
                format!("BleedAvoidChance = {:.0}%", stats.bleed_avoid)
            };
            return Ok(engine_immune(ailment, reason));
        }
        "poison" if stats.poison_avoid >= 100.0 || stats.chaos_inoculation => {
            let reason = if stats.chaos_inoculation {
                "Chaos Inoculation grants Chaos/Poison immunity".to_string()
            } else {
                format!("PoisonAvoidChance = {:.0}%", stats.poison_avoid)
            };
            return Ok(engine_immune(ailment, reason));
        }
        "stun" if stats.stun_avoid >= 100.0 => {
            return Ok(engine_immune(
                ailment,
                format!("StunAvoidChance = {:.0}%", stats.stun_avoid),
            ));
        }
        "shock" if stats.shock_avoid >= 100.0 => {
            return Ok(engine_immune(
                ailment,
                format!("ShockAvoidChance = {:.0}%", stats.shock_avoid),
            ));
        }
        "ignite" | "burn" if stats.ignite_avoid >= 100.0 => {
            return Ok(engine_immune(
                ailment,
                format!("IgniteAvoidChance = {:.0}%", stats.ignite_avoid),
            ));
        }
        "chill" if stats.chill_avoid >= 100.0 => {
            return Ok(engine_immune(
                ailment,
                format!("ChillAvoidChance = {:.0}%", stats.chill_avoid),
            ));
        }
        "curse" if stats.curse_avoid >= 100.0 => {
            return Ok(engine_immune(
                ailment,
                format!("CurseAvoidChance = {:.0}%", stats.curse_avoid),
            ));
        }
        _ => {}
    }

    let matching: Vec<&AilmentAnswer> = spec
        .answers
        .iter()
        .filter(|a| a.ailment.trim().eq_ignore_ascii_case(&ail))
        .collect();

    if matching.is_empty() {
        return Ok(AilmentAnswerCheck {
            ailment: ailment.to_string(),
            answered: false,
            source: "missing".to_string(),
            detail: format!(
                "required ailment '{ailment}' has neither engine immunity nor a declared [[answers]] entry"
            ),
        });
    }

    let mut last_err = String::new();
    for ans in matching {
        match verify_single_declared_answer(&ail, ans, spec, stats, graph, db)? {
            Ok((src, detail)) => {
                return Ok(AilmentAnswerCheck {
                    ailment: ailment.to_string(),
                    answered: true,
                    source: src,
                    detail,
                });
            }
            Err(reason) => last_err = reason,
        }
    }

    Ok(AilmentAnswerCheck {
        ailment: ailment.to_string(),
        answered: false,
        source: "unverified".to_string(),
        detail: last_err,
    })
}

fn engine_immune(ailment: &str, detail: String) -> AilmentAnswerCheck {
    AilmentAnswerCheck {
        ailment: ailment.to_string(),
        answered: true,
        source: "engine_immunity".to_string(),
        detail,
    }
}

fn effective_charm_slot_limit(spec: &BuildSpec) -> usize {
    if spec.tree.nodes.contains(&25100) {
        return 0;
    }
    let Some(belt) = spec.items.iter().find(|it| {
        it.slot
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("Belt"))
    }) else {
        return 3;
    };
    let mut parsed_slots: Option<usize> = None;
    for line in belt.raw.lines().map(str::trim) {
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("has ")
            && let Some(num_str) = rest
                .strip_suffix(" charm slots")
                .or_else(|| rest.strip_suffix(" charm slot"))
            && let Ok(n) = num_str.trim().parse::<usize>()
        {
            parsed_slots = Some(parsed_slots.map_or(n, |cur| cur.max(n)));
        }
    }
    parsed_slots.unwrap_or(3).min(3)
}

fn verify_single_declared_answer(
    ail: &str,
    ans: &AilmentAnswer,
    spec: &BuildSpec,
    stats: &EngineAilmentStats,
    graph: &PassiveGraph,
    db: &IndexDb,
) -> Result<std::result::Result<(String, String), String>> {
    let kind = ans.kind.trim().to_ascii_lowercase();

    match kind.as_str() {
        "charm" => {
            let max_slots = effective_charm_slot_limit(spec);
            if max_slots == 0 {
                return Ok(Err(format!(
                    "charm answer for '{ail}' is unusable because Oasis (25100) disables Charms"
                )));
            }
            let Some(item_ref) = ans.item.as_deref().or(ans.id.as_deref()) else {
                return Ok(Err(format!(
                    "charm answer for '{ail}' must specify `item` (item key or slot)"
                )));
            };
            let Some(item) = spec.items.iter().find(|it| {
                it.slot.as_deref().is_some_and(|s| {
                    parse_charm_slot_index(s).is_some_and(|idx| idx >= 1 && idx <= max_slots)
                        && (it.key.eq_ignore_ascii_case(item_ref)
                            || s.eq_ignore_ascii_case(item_ref))
                })
            }) else {
                return Ok(Err(format!(
                    "charm answer for '{ail}' references '{item_ref}', which is not equipped in an active Charm slot (1..={max_slots})"
                )));
            };

            if item_lines_match(item, db, |line| line_mitigates_ailment(line, ail))? {
                return Ok(Ok((
                    format!("charm:{}", item.key),
                    format!(
                        "verified equipped charm '{}' ({})",
                        item.key,
                        item.slot.as_deref().unwrap_or("Charm")
                    ),
                )));
            }
            Ok(Err(format!(
                "equipped charm '{}' does not appear to address '{ail}'",
                item.key
            )))
        }
        "threshold" => {
            if let Some(item_ref) = ans.item.as_deref() {
                let Some(item) = find_equipped_or_socketed_item(spec, item_ref) else {
                    return Ok(Err(format!(
                        "threshold answer for '{ail}' references missing item '{item_ref}'"
                    )));
                };
                if item_lines_match(item, db, |l| {
                    line_has_ailment_threshold(&clean_stat_for_match(l), ail)
                })? {
                    return Ok(Ok((
                        format!("threshold:item:{}", item.key),
                        format!("verified threshold answer on equipped item '{}'", item.key),
                    )));
                }
                return Ok(Err(format!(
                    "threshold answer item '{}' has no threshold modifier for '{ail}'",
                    item.key
                )));
            }
            if let Some(id_ref) = ans.id.as_deref() {
                if verify_allocated_passive_with_predicate(spec, id_ref, graph, db, |line| {
                    line_has_ailment_threshold(&clean_stat_for_match(line), ail)
                })? {
                    return Ok(Ok((
                        format!("threshold:passive:{id_ref}"),
                        format!("verified threshold passive '{id_ref}' for '{ail}'"),
                    )));
                }
                return Ok(Err(format!(
                    "threshold answer for '{ail}' references unallocated or unrelated passive '{id_ref}'"
                )));
            }
            let is_elem_ail = matches!(ail, "freeze" | "chill" | "shock" | "ignite" | "burn");
            let ok = if stats.chaos_inoculation {
                stats.energy_shield > 0.0
                    && match ail {
                        "stun" => {
                            stats.stun_threshold >= stats.energy_shield * 0.5
                                || stats.stun_avoid >= 50.0
                        }
                        _ if is_elem_ail => stats.ailment_threshold >= stats.energy_shield * 0.5,
                        _ => false,
                    }
            } else {
                stats.life > 0.0
                    && match ail {
                        "stun" => {
                            stats.stun_threshold > stats.life * 1.15 || stats.stun_avoid >= 50.0
                        }
                        _ if is_elem_ail => stats.ailment_threshold > stats.life * 0.6,
                        _ => false,
                    }
            };
            if ok {
                Ok(Ok((
                    "threshold:engine".to_string(),
                    format!(
                        "engine threshold verified (StunThreshold={:.0}, AilmentThreshold={:.0}, StunAvoid={:.0}%)",
                        stats.stun_threshold, stats.ailment_threshold, stats.stun_avoid
                    ),
                )))
            } else {
                Ok(Err(format!(
                    "threshold answer for '{ail}' is not backed by invested engine threshold (StunThreshold={:.0}, AilmentThreshold={:.0}, Life={:.0}, ES={:.0}, CI={})",
                    stats.stun_threshold,
                    stats.ailment_threshold,
                    stats.life,
                    stats.energy_shield,
                    stats.chaos_inoculation
                )))
            }
        }
        "immunity" | "passive" | "item" | "flask" | "gem" => {
            if let Some(item_ref) = ans.item.as_deref() {
                if kind == "gem" || kind == "passive" {
                    return Ok(Err(format!(
                        "{kind} answer for '{ail}' should specify `id`, not `item`"
                    )));
                }
                return verify_item_ailment_answer(spec, db, &kind, ail, item_ref);
            }
            if let Some(id_ref) = ans.id.as_deref() {
                if kind == "item" || kind == "flask" {
                    return verify_item_ailment_answer(spec, db, &kind, ail, id_ref);
                }
                if kind != "gem"
                    && verify_allocated_passive_with_predicate(spec, id_ref, graph, db, |line| {
                        line_mitigates_ailment(line, ail)
                    })?
                {
                    return Ok(Ok((
                        format!("{kind}:passive:{id_ref}"),
                        format!("verified {kind} passive '{id_ref}' for '{ail}'"),
                    )));
                }
                if kind != "passive" && verify_enabled_gem_with_ailment(spec, id_ref, ail, db)? {
                    return Ok(Ok((
                        format!("{kind}:gem:{id_ref}"),
                        format!("verified {kind} gem '{id_ref}' for '{ail}'"),
                    )));
                }
                return Ok(Err(format!(
                    "{kind} answer for '{ail}' could not verify {kind} '{id_ref}' mitigates '{ail}' in build/poe2.db"
                )));
            }
            Ok(Err(format!(
                "{kind} answer for '{ail}' must specify `item` or `id` (or achieve 100% engine avoidance)"
            )))
        }
        other => Ok(Err(format!(
            "unrecognized ailment answer kind '{other}' for '{ail}' (expected charm, immunity, threshold, passive, item, flask, or gem)"
        ))),
    }
}

fn item_lines_match(item: &ItemSpec, db: &IndexDb, pred: impl Fn(&str) -> bool) -> Result<bool> {
    let mut lines = collect_item_stat_lines(&item.raw);
    lines.extend(load_item_db_lines(&item.raw, db)?);
    Ok(lines.iter().any(|line| pred(line)))
}

fn verify_item_ailment_answer(
    spec: &BuildSpec,
    db: &IndexDb,
    kind: &str,
    ail: &str,
    item_ref: &str,
) -> Result<std::result::Result<(String, String), String>> {
    let Some(item) = find_equipped_or_socketed_item(spec, item_ref) else {
        return Ok(Err(format!(
            "{kind} answer for '{ail}' references unequipped item '{item_ref}'"
        )));
    };
    if item_lines_match(item, db, |line| line_mitigates_ailment(line, ail))? {
        return Ok(Ok((
            format!("{kind}:item:{}", item.key),
            format!("verified {kind} answer on item '{}'", item.key),
        )));
    }
    Ok(Err(format!(
        "{kind} answer item '{}' does not mitigate '{ail}'",
        item.key
    )))
}

fn find_equipped_or_socketed_item<'a>(spec: &'a BuildSpec, item_ref: &str) -> Option<&'a ItemSpec> {
    let norm_ref = strip_canonical_entity_prefix("item", item_ref);
    if norm_ref.is_empty() {
        return None;
    }
    spec.items.iter().find(|it| {
        is_item_equipped_or_socketed(spec, it)
            && (it.key.eq_ignore_ascii_case(norm_ref)
                || it
                    .slot
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(norm_ref)))
    })
}

fn verify_allocated_passive_with_predicate<F>(
    spec: &BuildSpec,
    passive_ref: &str,
    graph: &PassiveGraph,
    db: &IndexDb,
    predicate: F,
) -> Result<bool>
where
    F: Fn(&str) -> bool,
{
    let norm_ref = strip_canonical_entity_prefix("passive", passive_ref);
    if norm_ref.is_empty() {
        return Ok(false);
    }

    let alloc = collect_allocated_passives(spec, None);
    let cls = (!spec.character.class.trim().is_empty()).then_some(spec.character.class.as_str());
    let asc = resolve_ascendancy_id(graph, &spec.character.ascendancy);
    let parsed_id = norm_ref.parse::<u32>().ok();

    for &nid in &alloc {
        let id_matches = parsed_id == Some(nid);
        if let Some(node) = graph.resolve_node_ref(nid, cls, asc) {
            let eff = spec
                .tree
                .variants
                .get(&nid)
                .and_then(|&eid| node.variant_effect(eid));
            let name_matches = id_matches
                || node.name.eq_ignore_ascii_case(norm_ref)
                || eff.is_some_and(|e| e.name.eq_ignore_ascii_case(norm_ref));
            if name_matches
                && (node.clean_stats.iter().any(|line| predicate(line))
                    || eff.is_some_and(|e| e.clean_stats.iter().any(|line| predicate(line))))
            {
                return Ok(true);
            }
        } else if id_matches
            && let Some(row) = db.get_entity("passive", &nid.to_string(), "")?
            && row
                .json
                .get("clean_stats")
                .or_else(|| row.json.get("stats"))
                .and_then(serde_json::Value::as_array)
                .is_some_and(|a| {
                    a.iter()
                        .filter_map(serde_json::Value::as_str)
                        .any(&predicate)
                })
        {
            return Ok(true);
        }
    }

    let alloc_phrase = format!("allocates {}", norm_ref.to_ascii_lowercase());
    let anointed = spec.items.iter().any(|it| {
        is_item_equipped_or_socketed(spec, it)
            && it.raw.to_ascii_lowercase().contains(&alloc_phrase)
    });
    Ok(anointed
        && graph.nodes().values().any(|node| {
            (node.is_notable || node.is_blighted)
                && node.name.eq_ignore_ascii_case(norm_ref)
                && node.clean_stats.iter().any(|line| predicate(line))
        }))
}
