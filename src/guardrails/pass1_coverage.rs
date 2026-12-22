use std::collections::BTreeSet;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::db::IndexDb;
use crate::pob::{CoverageReport, GemCoverage, ItemCoverage, PartialModLine, PassiveCoverage};
use crate::tree::PassiveGraph;

use super::db_cache::GuardrailDbCache;
use super::types::{
    AuditFinding, collect_allocated_passives, find_enabled_matching_gems,
    is_item_equipped_or_socketed, item_matches_header, jewel_slots_for_item_key,
    parse_charm_slot_index, parse_raw_item_header, passive_matches_target, resolve_ascendancy_id,
    resolve_gem_or_skill_candidate_ids,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreMechanicCheck {
    pub declared: String,
    pub kind: String,
    pub target: String,
    pub present_in_build: bool,
    pub fully_parsed: bool,
    #[serde(default)]
    pub issues: Vec<String>,
}

impl CoreMechanicCheck {
    fn new(
        declared: &str,
        kind: &str,
        target: &str,
        present_in_build: bool,
        issues: Vec<String>,
    ) -> Self {
        Self {
            declared: declared.to_string(),
            kind: kind.to_string(),
            target: target.to_string(),
            present_in_build,
            fully_parsed: present_in_build && issues.is_empty(),
            issues,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pass1CoverageReport {
    pub passed: bool,
    pub engine_unverified: bool,
    pub total_passives: usize,
    pub total_items: usize,
    pub total_gems: usize,
    pub passive_issues: Vec<PassiveCoverage>,
    pub item_issues: Vec<ItemCoverage>,
    pub gem_issues: Vec<GemCoverage>,
    pub core_mechanics: Vec<CoreMechanicCheck>,
    pub engine_limits_hit: Vec<String>,
    pub findings: Vec<AuditFinding>,
}

/// Pass 1 — Model coverage (§6.6, §2.5, §8 Q8 & Q13).
///
/// - Lists every unparsed and partially parsed line on allocated passives, equipped items,
///   and enabled gems/supports from PoB2's runtime coverage report.
/// - Marks `engine_unverified = true` (failing Pass 1) whenever:
///   1. Any `spec.meta.core_mechanics` entity has an unparsed/partial/unsupported line.
///   2. The build depends on a known engine limit (§2.4 / §8 Q13), such as >3 charms or
///      a Timeless Jewel.
pub fn run_pass1_coverage(
    spec: &BuildSpec,
    coverage: &CoverageReport,
    graph: &PassiveGraph,
    db: &IndexDb,
) -> Result<Pass1CoverageReport> {
    let mut findings = Vec::new();
    let mut core_checks = Vec::new();
    let mut engine_limits_hit = Vec::new();
    let mut engine_unverified = false;
    let allocated_passives = collect_allocated_passives(spec, Some(graph));

    let check_passive = |declared: &str, target: &str| {
        check_core_passive(
            declared,
            target,
            spec,
            &allocated_passives,
            coverage,
            graph,
            db,
        )
    };
    for raw in &spec.meta.core_mechanics {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (kind, target) = split_core_mechanic(trimmed);
        let check = match kind.as_str() {
            "passive" => check_passive(trimmed, &target)?,
            "gem" | "support" => check_core_gem(trimmed, &kind, &target, spec, coverage, db)?,
            "item" | "unique" => check_core_item(trimmed, &kind, &target, spec, coverage),
            _ if target.parse::<u32>().is_ok() => check_passive(trimmed, &target)?,
            _ => {
                let mut found = check_passive(trimmed, &target)?;
                if !found.present_in_build {
                    found = check_core_gem(trimmed, "gem", &target, spec, coverage, db)?;
                }
                if !found.present_in_build {
                    found = check_core_item(trimmed, "item", &target, spec, coverage);
                }
                if found.present_in_build {
                    found
                } else {
                    let msg = format!(
                        "core_mechanics entry '{target}' was not found active/allocated in the build"
                    );
                    CoreMechanicCheck::new(trimmed, "auto", &target, false, vec![msg])
                }
            }
        };

        if !check.present_in_build {
            engine_unverified = true;
            findings.push(AuditFinding::error(
                1,
                "CORE_MECHANIC_NOT_IN_BUILD",
                format!(
                    "core_mechanics entry '{}' ({}:{}) was not found active/allocated in the build; cannot verify core mechanic coverage",
                    check.declared, check.kind, check.target
                ),
            ));
        } else if !check.fully_parsed {
            engine_unverified = true;
            findings.push(AuditFinding::error(
                1,
                "CORE_MECHANIC_UNPARSED",
                format!(
                    "core_mechanics entity '{}' has unparsed or partially parsed lines in PoB2: {}",
                    check.declared,
                    check.issues.join("; ")
                ),
            ));
        }
        core_checks.push(check);
    }

    let mut push_err = |code: &str, msg: String| {
        engine_unverified = true;
        findings.push(AuditFinding::error(1, code, msg));
    };
    if let Some(msg) = check_charm_limit_violation(spec) {
        engine_limits_hit.push(msg.clone());
        push_err("ENGINE_LIMIT_CHARMS", msg);
    }

    let db_cache = GuardrailDbCache::load_or_cached(db)?;
    for item in spec
        .items
        .iter()
        .filter(|it| is_item_equipped_or_socketed(spec, it))
    {
        let (rarity, title, base) = parse_raw_item_header(&item.raw);
        let is_timeless = base
            .as_deref()
            .is_some_and(|b| b.eq_ignore_ascii_case("Timeless Jewel"))
            || (matches!(rarity.as_str(), "UNIQUE" | "RELIC" | "")
                && title
                    .as_deref()
                    .is_some_and(|t| db_cache.is_timeless_unique(t)));
        if is_timeless {
            let label = title.or(base).unwrap_or_else(|| item.key.clone());
            let msg = format!(
                "item '{}' ({label}) is a Timeless Jewel, which cannot be verified headless (§8 Q13)",
                item.key
            );
            engine_limits_hit.push(msg.clone());
            push_err("ENGINE_LIMIT_TIMELESS_JEWEL", msg);
        }
    }

    if !coverage.passives.is_empty() || !coverage.items.is_empty() || !coverage.gems.is_empty() {
        findings.push(AuditFinding::info(
            1,
            "MODEL_COVERAGE_SUMMARY",
            format!(
                "runtime model coverage: {}/{} passives, {}/{} items, {}/{} gems have unparsed/partial lines",
                coverage.passives.len(),
                coverage.total_passives,
                coverage.items.len(),
                coverage.total_items,
                coverage.gems.len(),
                coverage.total_gems
            ),
        ));
    }

    Ok(Pass1CoverageReport {
        passed: !engine_unverified,
        engine_unverified,
        total_passives: coverage.total_passives,
        total_items: coverage.total_items,
        total_gems: coverage.total_gems,
        passive_issues: coverage.passives.clone(),
        item_issues: coverage.items.clone(),
        gem_issues: coverage.gems.clone(),
        core_mechanics: core_checks,
        engine_limits_hit,
        findings,
    })
}

/// The most charms PoB2 applies, whatever the build's charm limit (`CharmLimit` in `CalcPerform.lua`).
const MAX_CHARMS: usize = 6;

/// Static PoB2 engine limit check for more than [`MAX_CHARMS`] charms or a slot beyond them (§2.4).
/// Run BEFORE `sup.load_xml` so `Charm 7` produces a structured `engine_unverified: true` audit report
/// rather than aborting with an unstructured `APPLIED_STATE_MISMATCH`.
pub(crate) fn check_charm_limit_violation(spec: &BuildSpec) -> Option<String> {
    let mut equipped_charm_count = 0usize;
    let mut over_slot_charms = Vec::new();
    for item in &spec.items {
        let Some(slot) = item.slot.as_deref() else {
            continue;
        };
        if let Some(idx) = parse_charm_slot_index(slot) {
            equipped_charm_count += 1;
            if idx > MAX_CHARMS {
                over_slot_charms.push(format!("{} ({slot})", item.key));
            }
        } else if slot.to_ascii_lowercase().contains("charm") {
            equipped_charm_count += 1;
        }
    }
    (equipped_charm_count > MAX_CHARMS || !over_slot_charms.is_empty()).then(|| {
        format!(
            "build equips {equipped_charm_count} charms (slots over the cap: {over_slot_charms:?}); PoB2 caps charms at {MAX_CHARMS} (§2.4)"
        )
    })
}

fn split_core_mechanic(raw: &str) -> (String, String) {
    if let Some((prefix, rest)) = raw.split_once(':') {
        let p = prefix.trim().to_ascii_lowercase();
        if matches!(
            p.as_str(),
            "gem" | "support" | "passive" | "item" | "unique"
        ) {
            return (p, rest.trim().to_string());
        }
    }
    ("auto".to_string(), raw.trim().to_string())
}

fn check_core_passive(
    declared: &str,
    target: &str,
    spec: &BuildSpec,
    allocated_passives: &BTreeSet<u32>,
    coverage: &CoverageReport,
    graph: &PassiveGraph,
    db: &IndexDb,
) -> Result<CoreMechanicCheck> {
    let cls_opt =
        (!spec.character.class.trim().is_empty()).then_some(spec.character.class.as_str());
    let asc_opt = resolve_ascendancy_id(graph, &spec.character.ascendancy);

    let mut matched_ids: BTreeSet<u32> = BTreeSet::new();
    let mut anoint_present = false;
    if let Ok(nid) = target.parse::<u32>() {
        matched_ids.insert(nid);
    } else {
        for &nid in allocated_passives {
            if graph
                .resolve_node_ref(nid, cls_opt, asc_opt)
                .is_some_and(|node| passive_matches_target(node, spec, nid, target))
            {
                matched_ids.insert(nid);
            }
        }
        for pc in &coverage.passives {
            if pc.name.eq_ignore_ascii_case(target) {
                matched_ids.insert(pc.node_id);
            }
        }
        if super::db_cache::item_allocates_passive_name(spec, target) {
            anoint_present = true;
            for node in graph.nodes().values() {
                if (node.is_blighted || node.is_notable) && node.name.eq_ignore_ascii_case(target) {
                    matched_ids.insert(node.skill_id);
                }
            }
        }
    }

    let present_in_build = anoint_present
        || matched_ids.iter().any(|id| {
            allocated_passives.contains(id) || coverage.passives.iter().any(|p| p.node_id == *id)
        });
    let mut issues = Vec::new();
    for nid in &matched_ids {
        if let Some(pc) = coverage.passives.iter().find(|p| p.node_id == *nid) {
            let label = format!("passive {} ('{}')", pc.node_id, pc.name);
            push_coverage_line_issues(&mut issues, &label, &pc.unparsed_lines, &pc.partial_lines);
            if issues.is_empty() && (pc.unknown || pc.extra) {
                issues.push(format!(
                    "{label} flagged unknown={} extra={}",
                    pc.unknown, pc.extra
                ));
            }
        }
        super::db_cache::append_static_passive_variant_issues(spec, *nid, graph, db, &mut issues)?;
    }
    if !present_in_build {
        issues.push(format!("passive '{target}' is not allocated in the build"));
    }

    Ok(CoreMechanicCheck::new(
        declared,
        "passive",
        target,
        present_in_build,
        issues,
    ))
}

fn check_core_gem(
    declared: &str,
    kind: &str,
    target: &str,
    spec: &BuildSpec,
    coverage: &CoverageReport,
    db: &IndexDb,
) -> Result<CoreMechanicCheck> {
    let candidate_ids = resolve_gem_or_skill_candidate_ids(db, target)?;
    let mut present_in_build =
        !find_enabled_matching_gems(spec, &candidate_ids, Some(target)).is_empty();

    let mut issues = Vec::new();
    let has_ci = |s: &str| candidate_ids.iter().any(|c| c.eq_ignore_ascii_case(s));
    for gc in &coverage.gems {
        if gc.gem_id.as_deref().is_some_and(has_ci)
            || has_ci(&gc.skill_id)
            || gc.name.eq_ignore_ascii_case(target)
        {
            present_in_build = true;
            for ul in &gc.unsupported_lines {
                issues.push(format!(
                    "gem '{}' unsupported stat line: '{}' (stat={:?})",
                    gc.name,
                    ul.line.replace('\n', " "),
                    ul.stat
                ));
            }
        }
    }
    if !present_in_build {
        issues.push(format!("gem '{target}' is not active in the build"));
    }

    Ok(CoreMechanicCheck::new(
        declared,
        kind,
        target,
        present_in_build,
        issues,
    ))
}

fn check_core_item(
    declared: &str,
    kind: &str,
    target: &str,
    spec: &BuildSpec,
    coverage: &CoverageReport,
) -> CoreMechanicCheck {
    let matched_items: Vec<_> = spec
        .items
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            let jewel_slots = jewel_slots_for_item_key(spec, &item.key);
            if item.slot.as_deref().is_none_or(str::is_empty) && jewel_slots.is_empty() {
                return None;
            }
            let (_, title, base) = parse_raw_item_header(&item.raw);
            item_matches_header(item, title.as_deref(), base.as_deref(), target).then_some((
                (idx + 1) as u32,
                item.slot.clone(),
                title,
                jewel_slots,
            ))
        })
        .collect();

    let present_in_build = !matched_items.is_empty();
    let mut issues = Vec::new();
    for ic in &coverage.items {
        let matches = matched_items
            .iter()
            .any(|(item_id, slot, title, jewel_slots)| {
                ic.item_id == Some(*item_id)
                    || slot
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(&ic.slot))
                    || jewel_slots
                        .iter()
                        .any(|js| js.eq_ignore_ascii_case(&ic.slot))
                    || ic.name.eq_ignore_ascii_case(target)
                    || title.as_deref().is_some_and(|t| {
                        ic.name.eq_ignore_ascii_case(t)
                            || ic
                                .name
                                .to_ascii_lowercase()
                                .starts_with(&format!("{}, ", t.to_ascii_lowercase()))
                    })
            });
        if matches {
            let label = format!("item '{}' [{}]", ic.name, ic.slot);
            push_coverage_line_issues(&mut issues, &label, &ic.unparsed_lines, &ic.partial_lines);
        }
    }
    if !present_in_build {
        issues.push(format!(
            "item '{target}' is not equipped/socketed in the build"
        ));
    }
    CoreMechanicCheck::new(declared, kind, target, present_in_build, issues)
}

fn push_coverage_line_issues(
    issues: &mut Vec<String>,
    label: &str,
    unparsed: &[String],
    partial: &[PartialModLine],
) {
    issues.extend(unparsed.iter().map(|l| format!("{label} unparsed: {l}")));
    issues.extend(
        partial
            .iter()
            .map(|p| format!("{label} partial: '{}' (extra: '{}')", p.line, p.extra)),
    );
}
