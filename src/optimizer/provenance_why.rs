use std::collections::BTreeMap;

use crate::buildspec::BuildSpec;
use crate::tree::PassiveGraph;

use super::provenance::{
    AnointPick, AttributeBy, DroppedPick, NodeReason, ReasonKind, RunTool, resolved_node_name,
};
use super::staged_attrs::StagedAttributeFlip;

pub(super) fn tool_label(tool: RunTool) -> &'static str {
    match tool {
        RunTool::Optimize => "optimize",
        RunTool::SolveTree => "solve-tree",
    }
}

pub(super) fn attr_title(code: &str) -> &'static str {
    match code {
        "str" => "Str",
        "dex" => "Dex",
        "int" => "Int",
        _ => "Attr",
    }
}

fn attr_by_label(by: Option<AttributeBy>) -> &'static str {
    match by {
        Some(AttributeBy::Plan) => "plan choice",
        Some(AttributeBy::Default) | None => "class default",
        Some(AttributeBy::Greedy) => "chosen when added",
        Some(AttributeBy::Attributes) => "attribute stage",
        Some(AttributeBy::StarterReconcile) => "starter-gear reconcile",
        Some(AttributeBy::Staged) => "staged act repair",
    }
}

fn norm_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

fn fmt_signed_trim(v: f64, decimals: usize) -> String {
    let n = norm_zero(v);
    let s = format!("{n:+.decimals$}");
    if decimals == 0 || !s.contains('.') {
        return s;
    }
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "+0".to_string()
    } else {
        trimmed.to_string()
    }
}

fn fmt_terms(terms: &BTreeMap<String, f64>) -> String {
    let mut parts = Vec::new();
    for (key, label) in [
        ("str", "Str short"),
        ("dex", "Dex short"),
        ("int", "Int short"),
    ] {
        if let Some(&v) = terms.get(key) {
            parts.push(format!("{label} {:+.0}", norm_zero(v)));
        }
    }
    for (key, label) in [
        ("resist", "resist"),
        ("max_hit", "max hit"),
        ("recovery", "recovery"),
        ("resource", "resource"),
        ("clear", "clear"),
    ] {
        if let Some(&v) = terms.get(key) {
            parts.push(format!("{label} {}", fmt_signed_trim(v, 3)));
        }
    }
    parts.join(", ")
}

pub(super) fn format_anoint_note(anoint: &AnointPick) -> String {
    let mut metrics = Vec::new();
    if let Some(dps) = anoint.full_dps_pct {
        metrics.push(format!("{}% DPS", fmt_signed_trim(dps, 2)));
    }
    if let Some(ehp) = anoint.total_ehp_pct {
        metrics.push(format!("{}% EHP", fmt_signed_trim(ehp, 2)));
    }
    if metrics.is_empty() {
        format!("Anointed on amulet (rank {})", anoint.rank)
    } else {
        format!(
            "Anointed on amulet (rank {}, {})",
            anoint.rank,
            metrics.join(", ")
        )
    }
}

pub(super) fn format_dropped_why(
    dropped: &DroppedPick,
    graph: &PassiveGraph,
    spec: &BuildSpec,
) -> String {
    let asc_id = (!spec.character.ascendancy.trim().is_empty())
        .then(|| {
            graph
                .ascendancy(&spec.character.ascendancy)
                .map(|a| a.id.as_str())
        })
        .flatten();
    let targets = dropped
        .refill_targets
        .iter()
        .map(|&id| resolved_node_name(graph, &spec.character.class, asc_id, id))
        .collect::<Vec<_>>()
        .join(", ");
    let pt_word = if dropped.freed_points == 1 {
        "point"
    } else {
        "points"
    };
    format!(
        "Dropped after the attribute stage: greedy step {} took it to close {}; attribute nodes cover that now. Its {} {pt_word} went to {}: FullDPS {:+.1}%, TotalEHP {:+.1}%",
        dropped.step,
        fmt_terms(&dropped.terms),
        dropped.freed_points,
        if targets.is_empty() { "none" } else { &targets },
        norm_zero(dropped.full_dps_pct),
        norm_zero(dropped.total_ehp_pct),
    )
}

pub(super) fn format_recorded_why(
    node_id: u32,
    reason: &NodeReason,
    graph: &PassiveGraph,
    spec: &BuildSpec,
    allocated: &BTreeMap<u32, u8>,
    staged_flips: &[StagedAttributeFlip],
) -> String {
    let asc_id = (!spec.character.ascendancy.trim().is_empty())
        .then(|| {
            graph
                .ascendancy(&spec.character.ascendancy)
                .map(|a| a.id.as_str())
        })
        .flatten();
    let join_names = |ids: &[u32]| -> String {
        ids.iter()
            .map(|&id| resolved_node_name(graph, &spec.character.class, asc_id, id))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let mut text = match reason.kind {
        ReasonKind::Required => {
            if reason.source.as_deref() == Some("cli") {
                "Required by --required".to_string()
            } else {
                "Required by the plan (tree.required)".to_string()
            }
        }
        ReasonKind::Quest => "Free quest reward passive".to_string(),
        ReasonKind::Ascendancy => {
            if reason.source.as_deref() == Some("enumerate") {
                "Ascendancy node chosen by enumeration".to_string()
            } else {
                "Ascendancy node kept from the plan".to_string()
            }
        }
        ReasonKind::Backbone => {
            if !reason.serves.is_empty() {
                format!("Path to required {}", join_names(&reason.serves))
            } else if let Some(count) = reason.serves_count {
                format!("Trunk path to {count} planned nodes")
            } else {
                "Path in required backbone".to_string()
            }
        }
        ReasonKind::Greedy => {
            if let Some(dropped_id) = reason.replaces {
                let dropped_name =
                    resolved_node_name(graph, &spec.character.class, asc_id, dropped_id);
                let step = reason.step.unwrap_or(0);
                let cost = reason.cost.unwrap_or(0);
                let (_, dps, ehp) = reason
                    .per_pt
                    .as_ref()
                    .map(|p| (norm_zero(p.barrier), norm_zero(p.dps), norm_zero(p.ehp)))
                    .unwrap_or((0.0, 0.0, 0.0));
                format!(
                    "Refill step {step} after dropping {dropped_name}: {dps:+.0} DPS/pt, {ehp:+.0} EHP/pt; {cost} pts"
                )
            } else {
                format_greedy_why(reason)
            }
        }
        ReasonKind::Travel => {
            let step = reason.step.unwrap_or(0);
            let target = reason.target.unwrap_or(0);
            let target_name = resolved_node_name(graph, &spec.character.class, asc_id, target);
            let mut s = if let Some(dropped_id) = reason.replaces {
                let dropped_name =
                    resolved_node_name(graph, &spec.character.class, asc_id, dropped_id);
                format!("Path to {target_name} (refill after dropping {dropped_name})")
            } else {
                format!("Path to {target_name} (greedy step {step})")
            };
            if !allocated.contains_key(&target) {
                s.push_str(" (target later removed)");
            }
            let extra: Vec<u32> = reason
                .serves
                .iter()
                .copied()
                .filter(|&id| id != target)
                .collect();
            if !extra.is_empty() {
                s.push_str(&format!("; leads to {}", join_names(&extra)));
            } else if let Some(count) = reason.serves_count {
                s.push_str(&format!("; leads to {count} nodes"));
            }
            s
        }
        ReasonKind::WsSplit => {
            if let Some(m) = &reason.ws_move {
                format!(
                    "Added to WS{} by the weapon-set split (round {}, {}% DPS)",
                    m.to_ws,
                    m.round,
                    fmt_signed_trim(m.net_dps_gain_pct, 2)
                )
            } else {
                format!("Added to WS{} by the weapon-set split", reason.weapon_set)
            }
        }
        ReasonKind::Unexplained => "No recorded reason".to_string(),
    };

    if let Some(attr) = reason.attribute.as_deref() {
        let staged_flip = (reason.attribute_by == Some(AttributeBy::Staged))
            .then(|| {
                staged_flips
                    .iter()
                    .rev()
                    .find(|f| f.node == node_id && f.to == attr)
            })
            .flatten();
        if let Some(flip) = staged_flip {
            match flip.requirement.as_deref() {
                Some(req) => text.push_str(&format!(
                    " · +5 {} so {}'s {} requirement is met",
                    attr_title(attr),
                    req,
                    flip.act
                )),
                None => text.push_str(&format!(
                    " · +5 {} so {}'s attribute requirement is met",
                    attr_title(attr),
                    flip.act
                )),
            }
        } else {
            text.push_str(&format!(
                " · +5 {} ({})",
                attr_title(attr),
                attr_by_label(reason.attribute_by)
            ));
        }
    }
    if reason.kind != ReasonKind::WsSplit
        && let Some(m) = &reason.ws_move
    {
        text.push_str(&format!(
            " · moved to WS{} by the split (round {}, {}% DPS)",
            m.to_ws,
            m.round,
            fmt_signed_trim(m.net_dps_gain_pct, 2)
        ));
    }
    text
}

fn format_greedy_why(reason: &NodeReason) -> String {
    let step = reason.step.unwrap_or(0);
    let tier = reason.tier.unwrap_or(0);
    let cost = reason.cost.unwrap_or(0);
    let (barrier, dps, ehp) = reason
        .per_pt
        .as_ref()
        .map(|p| (norm_zero(p.barrier), norm_zero(p.dps), norm_zero(p.ehp)))
        .unwrap_or((0.0, 0.0, 0.0));
    let terms = fmt_terms(&reason.terms);
    let terms_part = if terms.is_empty() {
        String::new()
    } else {
        format!(" ({terms})")
    };
    if tier == 5 {
        format!(
            "Greedy step {step}, made the build pass the guardrails: barrier -{barrier:.3}/pt{terms_part}; {dps:+.0} DPS/pt, {ehp:+.0} EHP/pt; {cost} pts"
        )
    } else if (tier == 4 && barrier > 0.0) || tier == 1 {
        format!(
            "Greedy step {step}, guardrail pick: barrier -{barrier:.3}/pt{terms_part}; {dps:+.0} DPS/pt, {ehp:+.0} EHP/pt; {cost} pts"
        )
    } else if (tier == 4 && barrier <= 0.0) || tier == 3 {
        format!("Greedy step {step}, DPS pick: {dps:+.0} DPS/pt, {ehp:+.0} EHP/pt; {cost} pts")
    } else if tier == 2 {
        format!("Greedy step {step}, EHP pick: {ehp:+.0} EHP/pt; {cost} pts")
    } else {
        format!("Greedy step {step}: {dps:+.0} DPS/pt, {ehp:+.0} EHP/pt; {cost} pts")
    }
}
