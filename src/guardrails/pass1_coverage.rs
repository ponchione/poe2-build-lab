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
            "passive" => check_core_passive(trimmed, &target, &allocated_passives, coverage, graph),
            "gem" | "support" => check_core_gem(trimmed, &kind, &target, spec, coverage, db)?,
            "item" | "unique" => check_core_item(trimmed, &kind, &target, spec, coverage),
            _ => {
                // Unprefixed: try passive numeric id, then gem, then item.
                if target.parse::<u32>().is_ok() {
                    check_core_passive(trimmed, &target, &allocated_passives, coverage, graph)
                } else {
                    let gem_chk = check_core_gem(trimmed, "gem", &target, spec, coverage, db)?;
                    if gem_chk.present_in_build {
                        gem_chk
                    } else {
                        check_core_item(trimmed, "item", &target, spec, coverage)
                    }
                }
            }
        };

        if !check.present_in_build {
            findings.push(AuditFinding::warning(
                1,
                "CORE_MECHANIC_NOT_IN_BUILD",
                format!(
                    "core_mechanics entry '{}' ({}:{}) was not found active/allocated in the build",
                    check.declared, check.kind, check.target
                ),
            ));
        }
        if !check.fully_parsed {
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
        engine_unverified = true;
        let msg = format!(
            "build equips {equipped_charm_count} charms (over-3 slots: {:?}); PoB2 caps charms at 3 (§2.4)",
            over_slot_charms
        );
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

fn split_core_mechanic(raw: &str) -> (String, String) {
    if let Some((prefix, rest)) = raw.split_once(':') {
        let p = prefix.trim().to_ascii_lowercase();
        if matches!(p.as_str(), "gem" | "support" | "passive" | "item" | "unique") {
            return (p, rest.trim().to_string());
        }
    }
    ("auto".to_string(), raw.trim().to_string())
}

fn check_core_passive(
    declared: &str,
    target: &str,
    allocated_passives: &BTreeSet<u32>,
    coverage: &CoverageReport,
    graph: &PassiveGraph,
) -> CoreMechanicCheck {
    let mut matched_ids: Vec<u32> = Vec::new();
    if let Ok(nid) = target.parse::<u32>() {
        matched_ids.push(nid);
    } else {
        for &nid in allocated_passives {
            if let Some(node) = graph.node(nid)
                && node.name.eq_ignore_ascii_case(target)
            {
                matched_ids.push(nid);
            }
        }
    }

    let present_in_build = matched_ids
        .iter()
        .any(|id| allocated_passives.contains(id));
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

    CoreMechanicCheck {
        declared: declared.to_string(),
        kind: "passive".to_string(),
        target: target.to_string(),
        present_in_build,
        fully_parsed: issues.is_empty(),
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
        "SELECT id FROM entities WHERE kind IN ('gem', 'support') AND LOWER(name) = LOWER(?1)",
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
            if candidate_ids.iter().any(|c| c.eq_ignore_ascii_case(&gem.id)) {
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
        let skill_match = gc.skill_id.eq_ignore_ascii_case(target);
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

    Ok(CoreMechanicCheck {
        declared: declared.to_string(),
        kind: kind.to_string(),
        target: target.to_string(),
        present_in_build,
        fully_parsed: issues.is_empty(),
        issues,
    })
}

fn check_core_item(
    declared: &str,
    kind: &str,
    target: &str,
    spec: &BuildSpec,
    coverage: &CoverageReport,
) -> CoreMechanicCheck {
    let mut matched_item_indices: Vec<(u32, Option<String>, String)> = Vec::new();
    for (idx, item) in spec.items.iter().enumerate() {
        let is_equipped_or_socketed = item.slot.as_deref().is_some_and(|s| !s.is_empty())
            || spec.tree.jewels.values().any(|k| k == &item.key);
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
            matched_item_indices.push(((idx + 1) as u32, item.slot.clone(), item.key.clone()));
        }
    }

    let present_in_build = !matched_item_indices.is_empty();
    let mut issues = Vec::new();
    for ic in &coverage.items {
        let matches = matched_item_indices.iter().any(|(item_id, slot, _key)| {
            ic.item_id == Some(*item_id)
                || slot
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&ic.slot))
                || ic.name.eq_ignore_ascii_case(target)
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

    CoreMechanicCheck {
        declared: declared.to_string(),
        kind: kind.to_string(),
        target: target.to_string(),
        present_in_build,
        fully_parsed: issues.is_empty(),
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
