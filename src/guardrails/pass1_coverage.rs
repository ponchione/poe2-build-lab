use std::collections::BTreeSet;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::db::IndexDb;
use crate::pob::{CoverageReport, GemCoverage, ItemCoverage, PassiveCoverage};
use crate::tree::PassiveGraph;

use super::types::{AuditFinding, parse_charm_slot_index, parse_raw_item_header};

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pass1CoverageReport {
    pub passed: bool,
    pub engine_unverified: bool,
    pub total_passives: usize,
    pub total_items: usize,
    pub total_gems: usize,
    #[serde(default)]
    pub passive_issues: Vec<PassiveCoverage>,
    #[serde(default)]
    pub item_issues: Vec<ItemCoverage>,
    #[serde(default)]
    pub gem_issues: Vec<GemCoverage>,
    #[serde(default)]
    pub core_mechanics: Vec<CoreMechanicCheck>,
    #[serde(default)]
    pub engine_limits_hit: Vec<String>,
    #[serde(default)]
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
    let mut findings: Vec<AuditFinding> = Vec::new();
    let mut core_checks: Vec<CoreMechanicCheck> = Vec::new();
    let mut engine_limits_hit: Vec<String> = Vec::new();
    let mut engine_unverified = false;

    // Collect allocated passive IDs (including implied class/ascendancy start).
    let mut allocated_passives: BTreeSet<u32> = BTreeSet::new();
    allocated_passives.extend(spec.tree.nodes.iter().copied());
    allocated_passives.extend(spec.tree.weapon_set_1.iter().copied());
    allocated_passives.extend(spec.tree.weapon_set_2.iter().copied());
    allocated_passives.extend(spec.tree.weapon_set_3.iter().copied());
    if let Some(cls) = graph.class(&spec.character.class) {
        allocated_passives.insert(cls.start_node_id);
        if !spec.character.ascendancy.is_empty()
            && let Some(asc) = graph.ascendancy(&spec.character.ascendancy)
        {
            allocated_passives.insert(asc.start_node_id);
        }
    }

    // 1. Check each declared `core_mechanics` entry against runtime coverage.
    for entry in &spec.meta.core_mechanics {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (kind, target) = split_core_mechanic(trimmed);
        let check = match kind.as_str() {
            "passive" => {
                check_core_passive(trimmed, &target, spec, &allocated_passives, coverage, graph)
            }
            "gem" | "support" => check_core_gem(trimmed, &kind, &target, spec, coverage, db)?,
            "item" | "unique" => check_core_item(trimmed, &kind, &target, spec, coverage),
            _ => {
                // Unprefixed: try passive numeric ID or name first, then gem, then item.
                if target.parse::<u32>().is_ok() {
                    check_core_passive(trimmed, &target, spec, &allocated_passives, coverage, graph)
                } else {
                    let passive_chk = check_core_passive(
                        trimmed,
                        &target,
                        spec,
                        &allocated_passives,
                        coverage,
                        graph,
                    );
                    if passive_chk.present_in_build {
                        passive_chk
                    } else {
                        let gem_chk =
                            check_core_gem(trimmed, "gem", &target, spec, coverage, db)?;
                        if gem_chk.present_in_build {
                            gem_chk
                        } else {
                            let item_chk =
                                check_core_item(trimmed, "item", &target, spec, coverage);
                            if item_chk.present_in_build {
                                item_chk
                            } else {
                                CoreMechanicCheck {
                                    declared: trimmed.to_string(),
                                    kind: "auto".to_string(),
                                    target: target.clone(),
                                    present_in_build: false,
                                    fully_parsed: false,
                                    issues: vec![format!(
                                        "core_mechanics entry '{target}' was not found active/allocated in the build"
                                    )],
                                }
                            }
                        }
                    }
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

    // 2. Check known PoB2 engine limits (§2.4, §8 Q13).
    // 2a. Charms capped at 3 (CalcPerform.lua:1836; slots Charm 1..3 only).
    if let Some(msg) = check_charm_limit_violation(spec) {
        engine_unverified = true;
        engine_limits_hit.push(msg.clone());
        findings.push(AuditFinding::error(1, "ENGINE_LIMIT_CHARMS_OVER_3", msg));
    }

    // 2b. Timeless jewels (§8 Q13: Inflate is disabled headless and lookup tables are absent).
    let timeless_unique_names = load_timeless_unique_names(db)?;
    for item in &spec.items {
        let is_equipped_or_socketed = item.slot.as_deref().is_some_and(|s| !s.is_empty())
            || spec.tree.jewels.values().any(|k| k == &item.key);
        if !is_equipped_or_socketed {
            continue;
        }
        let (_rarity, title, base) = parse_raw_item_header(&item.raw);
        let is_timeless_base = base
            .as_deref()
            .is_some_and(|b| b.eq_ignore_ascii_case("Timeless Jewel"));
        let is_timeless_unique = title
            .as_deref()
            .is_some_and(|t| timeless_unique_names.contains(&t.to_ascii_lowercase()));
        if is_timeless_base || is_timeless_unique {
            engine_unverified = true;
            let label = title
                .or(base)
                .unwrap_or_else(|| item.key.clone());
            let msg = format!(
                "item '{}' ({label}) is a Timeless Jewel, which cannot be verified headless (§8 Q13)",
                item.key
            );
            engine_limits_hit.push(msg.clone());
            findings.push(AuditFinding::error(1, "ENGINE_LIMIT_TIMELESS_JEWEL", msg));
        }
    }

    // 3. Surface non-core unparsed/partial lines transparently as informational findings.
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

/// Static PoB2 engine limit check for >3 charms or `Charm 4+` slots (§2.4, `CalcPerform.lua:1836`).
/// Run BEFORE `sup.load_xml` so `Charm 4` produces a structured `engine_unverified: true` audit report
/// rather than aborting with an unstructured `APPLIED_STATE_MISMATCH`.
pub(crate) fn check_charm_limit_violation(spec: &BuildSpec) -> Option<String> {
    let mut equipped_charm_count = 0usize;
    let mut over_slot_charms: Vec<String> = Vec::new();
    for item in &spec.items {
        if let Some(slot) = item.slot.as_deref() {
            if let Some(idx) = parse_charm_slot_index(slot) {
                equipped_charm_count += 1;
                if idx > 3 {
                    over_slot_charms.push(format!("{} ({})", item.key, slot));
                }
            } else if slot.trim().to_ascii_lowercase().contains("charm") {
                equipped_charm_count += 1;
            }
        }
    }
    if equipped_charm_count > 3 || !over_slot_charms.is_empty() {
        Some(format!(
            "build equips {equipped_charm_count} charms (over-3 slots: {:?}); PoB2 caps charms at 3 (§2.4)",
            over_slot_charms
        ))
    } else {
        None
    }
}

fn split_core_mechanic(raw: &str) -> (String, String) {
    if let Some((prefix, rest)) = raw.split_once(':') {
        let p = prefix.trim().to_ascii_lowercase();
        if matches!(p.as_str(), "gem" | "support" | "passive" | "item" | "unique") {
            return (p, rest.trim().to_string());
        }
    }
    ("auto".to_string(), raw.trim().to_string())
}

fn strip_anoint_tags(line: &str) -> &str {
    let mut s = line.trim();
    for prefix in ["{enchant}", "{crafted}", "{implicit}"] {
        if s.len() >= prefix.len()
            && let Some(head) = s.get(..prefix.len())
            && head.eq_ignore_ascii_case(prefix)
        {
            s = s[prefix.len()..].trim_start();
        }
    }
    for suffix in ["(enchant)", "(implicit)", "(crafted)"] {
        if s.len() >= suffix.len() {
            let split_at = s.len() - suffix.len();
            if let Some(tail) = s.get(split_at..)
                && tail.eq_ignore_ascii_case(suffix)
            {
                s = s[..split_at].trim_end();
            }
        }
    }
    s
}

fn item_allocates_passive_name(spec: &BuildSpec, target: &str) -> bool {
    for item in &spec.items {
        let equipped = item.slot.as_deref().is_some_and(|s| !s.is_empty())
            || spec.tree.jewels.values().any(|k| k == &item.key);
        if !equipped {
            continue;
        }
        for line in item.raw.lines() {
            let clean = strip_anoint_tags(line);
            if let Some(head) = clean.get(..10)
                && head.eq_ignore_ascii_case("allocates ")
                && clean[10..].trim().eq_ignore_ascii_case(target)
            {
                return true;
            }
        }
    }
    false
}

fn check_core_passive(
    declared: &str,
    target: &str,
    spec: &BuildSpec,
    allocated_passives: &BTreeSet<u32>,
    coverage: &CoverageReport,
    graph: &PassiveGraph,
) -> CoreMechanicCheck {
    let cls_opt = (!spec.character.class.trim().is_empty()).then_some(spec.character.class.as_str());
    let asc_opt = (!spec.character.ascendancy.trim().is_empty())
        .then_some(spec.character.ascendancy.as_str());

    let mut matched_ids: BTreeSet<u32> = BTreeSet::new();
    let mut anoint_present = false;
    if let Ok(nid) = target.parse::<u32>() {
        matched_ids.insert(nid);
    } else {
        for &nid in allocated_passives {
            let resolved_match = graph
                .resolve_node(nid, cls_opt, asc_opt)
                .is_some_and(|node| {
                    node.name.eq_ignore_ascii_case(target)
                        || node.string_id.eq_ignore_ascii_case(target)
                        || spec
                            .tree
                            .variants
                            .get(&nid)
                            .and_then(|&eff_id| node.variant_effect(eff_id))
                            .is_some_and(|eff| eff.name.eq_ignore_ascii_case(target))
                });
            let runtime_match = coverage
                .passives
                .iter()
                .any(|p| p.node_id == nid && p.name.eq_ignore_ascii_case(target));
            if resolved_match || runtime_match {
                matched_ids.insert(nid);
            }
        }
        for pc in &coverage.passives {
            if pc.name.eq_ignore_ascii_case(target) {
                matched_ids.insert(pc.node_id);
            }
        }
        if item_allocates_passive_name(spec, target) {
            anoint_present = true;
            for node in graph.nodes().values() {
                if node.is_blighted && node.name.eq_ignore_ascii_case(target) {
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
            for line in &pc.unparsed_lines {
                issues.push(format!("passive {} ('{}') unparsed: {line}", pc.node_id, pc.name));
            }
            for pl in &pc.partial_lines {
                issues.push(format!(
                    "passive {} ('{}') partial: '{}' (extra: '{}')",
                    pc.node_id, pc.name, pl.line, pl.extra
                ));
            }
            if issues.is_empty() && (pc.unknown || pc.extra) {
                issues.push(format!(
                    "passive {} ('{}') flagged unknown={} extra={}",
                    pc.node_id, pc.name, pc.unknown, pc.extra
                ));
            }
        }
    }
    if !present_in_build {
        issues.push(format!(
            "passive '{target}' is not allocated in the build"
        ));
    }

    CoreMechanicCheck {
        declared: declared.to_string(),
        kind: "passive".to_string(),
        target: target.to_string(),
        present_in_build,
        fully_parsed: present_in_build && issues.is_empty(),
        issues,
    }
}

fn check_core_gem(
    declared: &str,
    kind: &str,
    target: &str,
    spec: &BuildSpec,
    coverage: &CoverageReport,
    db: &IndexDb,
) -> Result<CoreMechanicCheck> {
    // Also allow matching by display name via `data/poe2.db`.
    let mut candidate_ids: BTreeSet<String> = BTreeSet::new();
    candidate_ids.insert(target.to_string());
    if let Ok(mut stmt) = db.connection().prepare(
        "SELECT id FROM entities WHERE kind IN ('gem', 'support', 'skill') AND LOWER(name) = LOWER(?1)",
    ) {
        let rows = stmt.query_map([target], |r| r.get::<_, String>(0))?;
        for row in rows {
            candidate_ids.insert(row?);
        }
    }

    let mut present_in_build = false;
    for group in &spec.skills {
        if !group.enabled {
            continue;
        }
        for gem in &group.gems {
            if !gem.enabled {
                continue;
            }
            let id_hit = !gem.id.is_empty()
                && candidate_ids.iter().any(|c| c.eq_ignore_ascii_case(&gem.id));
            let skill_id_hit = gem
                .skill_id
                .as_deref()
                .is_some_and(|sid| candidate_ids.iter().any(|c| c.eq_ignore_ascii_case(sid)));
            let name_spec_hit = gem
                .name_spec
                .as_deref()
                .is_some_and(|ns| ns.eq_ignore_ascii_case(target));
            if id_hit || skill_id_hit || name_spec_hit {
                present_in_build = true;
            }
        }
    }

    let mut issues = Vec::new();
    for gc in &coverage.gems {
        let id_match = gc
            .gem_id
            .as_deref()
            .is_some_and(|gid| candidate_ids.iter().any(|c| c.eq_ignore_ascii_case(gid)));
        let skill_match = candidate_ids
            .iter()
            .any(|c| c.eq_ignore_ascii_case(&gc.skill_id));
        let name_match = gc.name.eq_ignore_ascii_case(target);
        if id_match || skill_match || name_match {
            present_in_build = true;
            for ul in &gc.unsupported_lines {
                let clean = ul.line.replace('\n', " ");
                issues.push(format!(
                    "gem '{}' unsupported stat line: '{}' (stat={:?})",
                    gc.name, clean, ul.stat
                ));
            }
        }
    }
    if !present_in_build {
        issues.push(format!("gem '{target}' is not active in the build"));
    }

    Ok(CoreMechanicCheck {
        declared: declared.to_string(),
        kind: kind.to_string(),
        target: target.to_string(),
        present_in_build,
        fully_parsed: present_in_build && issues.is_empty(),
        issues,
    })
}

struct MatchedCoreItem {
    item_id: u32,
    slot: Option<String>,
    title: Option<String>,
    jewel_slots: Vec<String>,
}

fn check_core_item(
    declared: &str,
    kind: &str,
    target: &str,
    spec: &BuildSpec,
    coverage: &CoverageReport,
) -> CoreMechanicCheck {
    let mut matched_items: Vec<MatchedCoreItem> = Vec::new();
    for (idx, item) in spec.items.iter().enumerate() {
        let jewel_slots: Vec<String> = spec
            .tree
            .jewels
            .iter()
            .filter(|(_, k)| *k == &item.key)
            .map(|(nid, _)| format!("Jewel {nid}"))
            .collect();
        let is_equipped_or_socketed =
            item.slot.as_deref().is_some_and(|s| !s.is_empty()) || !jewel_slots.is_empty();
        if !is_equipped_or_socketed {
            continue;
        }
        let (_rarity, title, base) = parse_raw_item_header(&item.raw);
        let key_match = item.key.eq_ignore_ascii_case(target);
        let slot_match = item
            .slot
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case(target));
        let title_match = title
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case(target));
        let base_match = base
            .as_deref()
            .is_some_and(|b| b.eq_ignore_ascii_case(target));
        if key_match || slot_match || title_match || base_match {
            matched_items.push(MatchedCoreItem {
                item_id: (idx + 1) as u32,
                slot: item.slot.clone(),
                title,
                jewel_slots,
            });
        }
    }

    let present_in_build = !matched_items.is_empty();
    let mut issues = Vec::new();
    for ic in &coverage.items {
        let matches = matched_items.iter().any(|m| {
            ic.item_id == Some(m.item_id)
                || m.slot
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&ic.slot))
                || m.jewel_slots
                    .iter()
                    .any(|js| js.eq_ignore_ascii_case(&ic.slot))
                || ic.name.eq_ignore_ascii_case(target)
                || m.title.as_deref().is_some_and(|t| {
                    ic.name.eq_ignore_ascii_case(t)
                        || ic
                            .name
                            .to_ascii_lowercase()
                            .starts_with(&format!("{}, ", t.to_ascii_lowercase()))
                })
        });
        if matches {
            for line in &ic.unparsed_lines {
                issues.push(format!("item '{}' [{}] unparsed: {line}", ic.name, ic.slot));
            }
            for pl in &ic.partial_lines {
                issues.push(format!(
                    "item '{}' [{}] partial: '{}' (extra: '{}')",
                    ic.name, ic.slot, pl.line, pl.extra
                ));
            }
        }
    }
    if !present_in_build {
        issues.push(format!("item '{target}' is not equipped/socketed in the build"));
    }

    CoreMechanicCheck {
        declared: declared.to_string(),
        kind: kind.to_string(),
        target: target.to_string(),
        present_in_build,
        fully_parsed: present_in_build && issues.is_empty(),
        issues,
    }
}

fn load_timeless_unique_names(db: &IndexDb) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    let mut stmt = db.connection().prepare(
        "SELECT name, json FROM entities WHERE kind = 'unique' AND LOWER(json) LIKE '%timeless%'",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (name, json_str) = row?;
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&json_str) {
            let base = val
                .get("base_name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if base.eq_ignore_ascii_case("Timeless Jewel") {
                names.insert(name.to_ascii_lowercase());
            }
        }
    }
    Ok(names)
}
