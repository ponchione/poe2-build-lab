use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, ConfigValue as SpecConfigValue, UptimeClaim};
use crate::db::IndexDb;
use crate::pob::{AppliedStateReport, ConfigValue as PobConfigValue};
use crate::tree::PassiveGraph;

use super::profiles::{GuardrailProfile, MilestoneProfile};
use super::types::{
    AuditFinding, EvalMetricsSummary, is_flask_or_charm_slot, parse_raw_item_header,
    strip_canonical_entity_prefix,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaimEvaluation {
    pub var: String,
    pub uptime: f64,
    pub source_kind: String,
    pub source_id: String,
    pub source_verified: bool,
    pub included_in_headline: bool,
    pub is_burst_only: bool,
    pub is_flask_or_charm: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConditionalEntityReview {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub conditional_lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pass2ConfigReport {
    pub passed: bool,
    pub headline_min_uptime: f64,
    #[serde(default)]
    pub non_default_config_keys: Vec<String>,
    #[serde(default)]
    pub unclaimed_config_keys: Vec<String>,
    #[serde(default)]
    pub unclaimed_flask_or_charm_slots: Vec<String>,
    #[serde(default)]
    pub custom_mods: Vec<String>,
    #[serde(default)]
    pub claims: Vec<ClaimEvaluation>,
    #[serde(default)]
    pub burst_only_vars: Vec<String>,
    pub has_burst_separation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst_metrics: Option<EvalMetricsSummary>,
    #[serde(default)]
    pub conditional_review: Vec<ConditionalEntityReview>,
    #[serde(default)]
    pub findings: Vec<AuditFinding>,
}

/// Output of Pass 2 analysis, including an optional headline-only [`BuildSpec`] when one or more
/// valid claims fall below `profile.config.headline_min_uptime` and must be switched off for
/// headline numbers (§6.6 Pass 2).
pub struct Pass2Analysis {
    pub report: Pass2ConfigReport,
    pub headline_spec_override: Option<BuildSpec>,
}

#[derive(Debug, Clone)]
struct QuestOptionSpec {
    act: u8,
    valid_options: BTreeSet<String>,
}

/// Pass 2 — Honest configuration (§6.6).
///
/// - Establishes the baseline: PoB2 defaults + milestone context (`resistancePenalty`, `enemyIsBoss`,
///   act-gated quest checkboxes, and act-gated quest option choices verified in `data/poe2.db`).
/// - Rejects any non-default config input or active flask/charm toggle lacking a valid
///   `uptime_claims` entry whose source gem, passive, or item is present and enabled.
/// - Separates claims below `profile.config.headline_min_uptime` into `burst_only_vars` and
///   constructs a clean `headline_spec_override` with burst-only claims disabled so headline
///   numbers and Pass 4/5 evaluations never include low-uptime burst padding.
/// - Lists supports and passives whose text carries conditional clauses using `data/poe2.db`.
pub fn run_pass2_config(
    spec: &BuildSpec,
    milestone: &MilestoneProfile,
    profile: &GuardrailProfile,
    applied_state: &AppliedStateReport,
    graph: &PassiveGraph,
    db: &IndexDb,
) -> Result<Pass2Analysis> {
    let mut findings: Vec<AuditFinding> = Vec::new();
    let min_uptime = profile.config.headline_min_uptime;

    // 1. Load lawful quest option choices from `data/poe2.db`.
    let quest_options = load_quest_options_from_db(db)?;

    // 2. Reject custom config mods (from PoB2 applied_state AND preserved spec.custom_modifier_blocks)
    //    unless explicitly allowed by profile (H5).
    let mut custom_mods: Vec<String> = Vec::new();
    for cm in &applied_state.custom_mods {
        let trimmed = cm.trim();
        if !trimmed.is_empty() && !custom_mods.iter().any(|existing| existing == trimmed) {
            custom_mods.push(trimmed.to_string());
        }
    }
    for block in &spec.custom_modifier_blocks {
        if !block.enabled {
            continue;
        }
        let trimmed = block.text.trim();
        if !trimmed.is_empty() && !custom_mods.iter().any(|existing| existing == trimmed) {
            custom_mods.push(trimmed.to_string());
        }
    }
    if !custom_mods.is_empty() && !profile.config.allow_custom_mods {
        findings.push(AuditFinding::error(
            2,
            "CUSTOM_CONFIG_MODS_DISALLOWED",
            format!(
                "build contains {} PoB2 custom config mod block(s); custom config mods are disallowed by profile",
                custom_mods.len()
            ),
        ));
    }

    // 3. Validate all declared `uptime_claims` (unique var, uptime range, source present & enabled).
    let mut var_counts: BTreeMap<String, usize> = BTreeMap::new();
    for claim in &spec.uptime_claims {
        *var_counts.entry(claim.var.trim().to_string()).or_insert(0) += 1;
    }

    let mut claim_evals: Vec<ClaimEvaluation> = Vec::new();
    let mut valid_claims_by_var: BTreeMap<String, &UptimeClaim> = BTreeMap::new();
    let mut burst_only_vars: Vec<String> = Vec::new();
    let mut burst_only_var_set: BTreeSet<String> = BTreeSet::new();
    let mut seen_claim_vars: BTreeSet<String> = BTreeSet::new();

    for claim in &spec.uptime_claims {
        let trimmed_var = claim.var.trim();
        let var_non_empty = !trimmed_var.is_empty();
        if !var_non_empty {
            findings.push(AuditFinding::error(
                2,
                "INVALID_CLAIM_VAR",
                "uptime_claims entry has an empty config var name",
            ));
        }
        let is_duplicate_occurrence = var_non_empty && !seen_claim_vars.insert(trimmed_var.to_string());
        if is_duplicate_occurrence {
            findings.push(AuditFinding::error(
                2,
                "DUPLICATE_UPTIME_CLAIM",
                format!(
                    "duplicate uptime_claims entry for config var '{}' (each config var may be claimed at most once)",
                    claim.var
                ),
            ));
        }
        let has_duplicates = var_counts.get(trimmed_var).copied().unwrap_or(0) > 1;

        let uptime_ok = claim.uptime.is_finite() && (0.0..=1.0).contains(&claim.uptime);
        if !uptime_ok {
            findings.push(AuditFinding::error(
                2,
                "INVALID_CLAIM_UPTIME",
                format!(
                    "uptime_claim '{}' has invalid uptime {} (must be finite in 0.0..=1.0)",
                    claim.var, claim.uptime
                ),
            ));
        }

        let source_verified = verify_claim_source(spec, claim, graph, db)?;
        if !source_verified {
            findings.push(AuditFinding::error(
                2,
                "INVALID_CLAIM_SOURCE",
                format!(
                    "uptime_claim '{}' cites source {}:{} which is not present/enabled in the build",
                    claim.var, claim.source.kind, claim.source.id
                ),
            ));
        }

        let claim_valid = var_non_empty && !has_duplicates && uptime_ok && source_verified;
        let is_flask_or_charm = is_claim_for_flask_or_charm(spec, claim);
        let included_in_headline = claim_valid && claim.uptime >= min_uptime;
        let is_burst_only = claim_valid && claim.uptime < min_uptime;

        if claim_valid {
            valid_claims_by_var.insert(claim.var.clone(), claim);
            if is_burst_only && burst_only_var_set.insert(claim.var.clone()) {
                burst_only_vars.push(claim.var.clone());
            }
        }

        claim_evals.push(ClaimEvaluation {
            var: claim.var.clone(),
            uptime: claim.uptime,
            source_kind: claim.source.kind.clone(),
            source_id: claim.source.id.clone(),
            source_verified,
            included_in_headline,
            is_burst_only,
            is_flask_or_charm,
        });
    }

    // 4. Inspect every non-default config key from PoB2 applied_state AND explicit `spec.config`.
    let mut all_checked_keys: BTreeSet<String> = applied_state.non_default_config.keys().cloned().collect();
    all_checked_keys.extend(spec.config.keys().cloned());

    let mut unclaimed_config_keys: Vec<String> = Vec::new();
    for key in &all_checked_keys {
        // 4a. Milestone baseline keys.
        if key == "resistancePenalty" {
            if let Some(applied) = applied_state.non_default_config.get(key)
                && !pob_value_matches_i64(applied, i64::from(milestone.resistance_penalty))
            {
                findings.push(AuditFinding::error(
                    2,
                    "MILESTONE_BASELINE_TAMPERED",
                    format!(
                        "config 'resistancePenalty' applied as {:?}, but milestone '{}' requires {}",
                        applied, milestone.name, milestone.resistance_penalty
                    ),
                ));
            } else if let Some(spec_v) = spec.config.get(key)
                && !spec_value_matches_i64(spec_v, i64::from(milestone.resistance_penalty))
            {
                findings.push(AuditFinding::error(
                    2,
                    "MILESTONE_BASELINE_TAMPERED",
                    format!(
                        "spec.config overrides 'resistancePenalty' to {:?}, but milestone '{}' requires {}",
                        spec_v, milestone.name, milestone.resistance_penalty
                    ),
                ));
            }
            continue;
        }
        if key == "enemyIsBoss" {
            if let Some(applied) = applied_state.non_default_config.get(key)
                && !pob_value_matches_str(applied, &milestone.enemy_is_boss)
            {
                findings.push(AuditFinding::error(
                    2,
                    "MILESTONE_BASELINE_TAMPERED",
                    format!(
                        "config 'enemyIsBoss' applied as {:?}, but milestone '{}' requires '{}'",
                        applied, milestone.name, milestone.enemy_is_boss
                    ),
                ));
            } else if let Some(spec_v) = spec.config.get(key)
                && !spec_value_matches_str(spec_v, &milestone.enemy_is_boss)
            {
                findings.push(AuditFinding::error(
                    2,
                    "MILESTONE_BASELINE_TAMPERED",
                    format!(
                        "spec.config overrides 'enemyIsBoss' to {:?}, but milestone '{}' requires '{}'",
                        spec_v, milestone.name, milestone.enemy_is_boss
                    ),
                ));
            }
            continue;
        }
        if let Some(&expected_enabled) = milestone.quest_rewards.get(key) {
            let applied_mismatch = applied_state
                .non_default_config
                .get(key)
                .is_some_and(|v| !pob_value_matches_bool(v, expected_enabled));
            let spec_mismatch = spec
                .config
                .get(key)
                .is_some_and(|v| !spec_value_matches_bool(v, expected_enabled));
            if applied_mismatch || spec_mismatch {
                findings.push(AuditFinding::error(
                    2,
                    "MILESTONE_BASELINE_TAMPERED",
                    format!(
                        "quest reward '{}' does not match milestone '{}' (act {}, expected {})",
                        key, milestone.name, milestone.act, expected_enabled
                    ),
                ));
            }
            continue;
        }

        // 4b. Lawful quest option rewards (verified against `data/poe2.db` and `milestone.act`).
        if let Some(qopt) = quest_options.get(key) {
            let chosen = applied_state
                .non_default_config
                .get(key)
                .and_then(|v| match v {
                    PobConfigValue::String(s) => Some(s.as_str()),
                    _ => None,
                })
                .or_else(|| {
                    spec.config.get(key).and_then(|v| match v {
                        SpecConfigValue::String(s) => Some(s.as_str()),
                        _ => None,
                    })
                });
            if let Some(choice) = chosen
                && !choice.eq_ignore_ascii_case("None")
                && !choice.is_empty()
            {
                if qopt.act > milestone.act {
                    findings.push(AuditFinding::error(
                        2,
                        "FUTURE_ACT_QUEST_REWARD",
                        format!(
                            "quest reward choice '{}' = '{}' is from Act {}, unavailable in milestone '{}' (Act {})",
                            key, choice, qopt.act, milestone.name, milestone.act
                        ),
                    ));
                } else if !qopt.valid_options.contains(choice) {
                    unclaimed_config_keys.push(key.clone());
                    findings.push(AuditFinding::error(
                        2,
                        "UNCLAIMED_CONFIG_TOGGLE",
                        format!(
                            "quest reward choice '{}' has unrecognized option '{}'",
                            key, choice
                        ),
                    ));
                }
            }
            continue;
        }

        // 4c. Any other non-default config key MUST be backed by a valid uptime_claim.
        // Skip keys that only appeared in `spec.config` with a falsy/default value and were NOT
        // reported as non-default by PoB2.
        let is_non_default_in_pob = applied_state.non_default_config.contains_key(key);
        let is_explicit_non_false = spec.config.get(key).is_some_and(|v| !is_falsy_spec_val(v));
        if !is_non_default_in_pob && !is_explicit_non_false {
            continue;
        }

        let has_any_claim = spec.uptime_claims.iter().any(|c| c.var == *key);
        if !has_any_claim {
            unclaimed_config_keys.push(key.clone());
            let val_desc = applied_state
                .non_default_config
                .get(key)
                .map(|v| format!("{v:?}"))
                .or_else(|| spec.config.get(key).map(|v| format!("{v:?}")))
                .unwrap_or_else(|| "?".to_string());
            findings.push(AuditFinding::error(
                2,
                "UNCLAIMED_CONFIG_TOGGLE",
                format!(
                    "non-default PoB2 config input '{}' = {} has no backing uptime_claims entry",
                    key, val_desc
                ),
            ));
        } else if !valid_claims_by_var.contains_key(key) {
            // Invalid source / invalid uptime was already recorded above.
            unclaimed_config_keys.push(key.clone());
        }
    }

    // 5. Check every active Flask / Charm toggle (`item.active == true`).
    let mut unclaimed_flask_or_charm_slots: Vec<String> = Vec::new();
    let mut burst_only_item_keys: BTreeSet<String> = BTreeSet::new();

    for item in &spec.items {
        let Some(slot) = item.slot.as_deref() else {
            continue;
        };
        if !item.active || !is_flask_or_charm_slot(slot) {
            continue;
        }
        let matching_claim = spec
            .uptime_claims
            .iter()
            .find(|c| claim_matches_item(c, &item.key, slot));

        match matching_claim {
            None => {
                let desc = format!("{} ({})", item.key, slot);
                unclaimed_flask_or_charm_slots.push(desc.clone());
                findings.push(AuditFinding::error(
                    2,
                    "UNCLAIMED_FLASK_OR_CHARM_TOGGLE",
                    format!(
                        "active flask/charm {desc} is toggled on without a backing uptime_claims entry"
                    ),
                ));
            }
            Some(claim) => {
                if !valid_claims_by_var.contains_key(&claim.var) {
                    unclaimed_flask_or_charm_slots.push(format!("{} ({})", item.key, slot));
                } else if claim.uptime < min_uptime {
                    burst_only_item_keys.insert(item.key.clone());
                }
            }
        }
    }

    // 6. Build headline-only spec if any valid claim is burst-only (`uptime < headline_min_uptime`).
    let has_burst_separation = !burst_only_vars.is_empty() || !burst_only_item_keys.is_empty();
    let headline_spec_override = if has_burst_separation {
        let mut headline_spec = spec.clone();
        headline_spec
            .uptime_claims
            .retain(|c| !burst_only_var_set.contains(&c.var));
        for var in &burst_only_var_set {
            headline_spec.config.remove(var);
        }
        for item in &mut headline_spec.items {
            if burst_only_item_keys.contains(&item.key) {
                item.active = false;
            }
        }
        findings.push(AuditFinding::info(
            2,
            "BURST_CLAIMS_SEPARATED",
            format!(
                "{} low-uptime claim(s) (< {:.0}% threshold) switched off for headline numbers and reported separately as burst: {:?}",
                burst_only_vars.len(),
                min_uptime * 100.0,
                burst_only_vars
            ),
        ));
        Some(headline_spec)
    } else {
        None
    };

    // 7. Collect conditional supports and passives for review via `data/poe2.db`.
    let conditional_review = collect_conditional_review(spec, graph, db)?;

    let passed = findings
        .iter()
        .all(|f| f.severity != super::types::FindingSeverity::Error);

    let report = Pass2ConfigReport {
        passed,
        headline_min_uptime: min_uptime,
        non_default_config_keys: applied_state.non_default_config.keys().cloned().collect(),
        unclaimed_config_keys,
        unclaimed_flask_or_charm_slots,
        custom_mods,
        claims: claim_evals,
        burst_only_vars,
        has_burst_separation,
        burst_metrics: None,
        conditional_review,
        findings,
    };

    Ok(Pass2Analysis {
        report,
        headline_spec_override,
    })
}

fn load_quest_options_from_db(db: &IndexDb) -> Result<BTreeMap<String, QuestOptionSpec>> {
    let mut out = BTreeMap::new();
    let mut stmt = db
        .connection()
        .prepare("SELECT json FROM entities WHERE kind = 'quest_reward'")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    for row in rows {
        let raw = row?;
        let val: serde_json::Value = serde_json::from_str(&raw)?;
        let Some(var) = val.get("config_var").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(opts) = val.get("options").and_then(serde_json::Value::as_array) else {
            continue;
        };
        if opts.is_empty() {
            continue;
        }
        let act = val
            .get("act")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u8;
        let mut valid_options = BTreeSet::new();
        valid_options.insert("None".to_string());
        for opt in opts {
            if let Some(s) = opt.as_str() {
                valid_options.insert(s.to_string());
            }
        }
        out.insert(var.to_string(), QuestOptionSpec { act, valid_options });
    }
    Ok(out)
}

pub(crate) fn verify_claim_source(
    spec: &BuildSpec,
    claim: &UptimeClaim,
    graph: &PassiveGraph,
    db: &IndexDb,
) -> Result<bool> {
    let kind = claim.source.kind.trim().to_ascii_lowercase();
    let target = strip_canonical_entity_prefix(&kind, &claim.source.id);
    if target.is_empty() {
        return Ok(false);
    }

    match kind.as_str() {
        "gem" | "support" => {
            let mut valid_ids: BTreeSet<String> = BTreeSet::new();
            valid_ids.insert(target.to_string());
            let mut stmt = db.connection().prepare(
                "SELECT id FROM entities WHERE kind IN ('gem', 'support') AND LOWER(name) = LOWER(?1)",
            )?;
            let rows = stmt.query_map([target], |r| r.get::<_, String>(0))?;
            for row in rows {
                valid_ids.insert(row?);
            }
            for group in &spec.skills {
                if !group.enabled {
                    continue;
                }
                for gem in &group.gems {
                    if !gem.enabled {
                        continue;
                    }
                    let id_matches = !gem.id.is_empty()
                        && valid_ids.iter().any(|id| id.eq_ignore_ascii_case(&gem.id));
                    let skill_id_matches = gem.skill_id.as_deref().is_some_and(|sid| {
                        valid_ids.iter().any(|id| id.eq_ignore_ascii_case(sid))
                    });
                    if id_matches || skill_id_matches {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        }
        "passive" | "node" | "keystone" | "notable" | "ascendancy" => {
            let mut alloc: BTreeSet<u32> = BTreeSet::new();
            alloc.extend(spec.tree.nodes.iter().copied());
            alloc.extend(spec.tree.weapon_set_1.iter().copied());
            alloc.extend(spec.tree.weapon_set_2.iter().copied());
            alloc.extend(spec.tree.weapon_set_3.iter().copied());
            if let Some(cls) = graph.class(&spec.character.class) {
                alloc.insert(cls.start_node_id);
                if !spec.character.ascendancy.is_empty()
                    && let Some(asc) = graph.ascendancy(&spec.character.ascendancy)
                {
                    alloc.insert(asc.start_node_id);
                }
            }

            if let Ok(nid) = target.parse::<u32>() {
                return Ok(alloc.contains(&nid));
            }
            let cls_name = Some(spec.character.class.as_str());
            let asc_opt = if spec.character.ascendancy.is_empty() {
                None
            } else {
                Some(spec.character.ascendancy.as_str())
            };
            for &nid in &alloc {
                if let Some(node) = graph.resolve_node(nid, cls_name, asc_opt)
                    && (node.name.eq_ignore_ascii_case(target)
                        || node.string_id.eq_ignore_ascii_case(target))
                {
                    return Ok(true);
                }
            }
            // Also check item-granted passives ("Allocates <Name>").
            let alloc_phrase = format!("allocates {}", target.to_ascii_lowercase());
            for item in &spec.items {
                if item.slot.as_deref().is_some_and(|s| !s.is_empty())
                    && item.raw.to_ascii_lowercase().contains(&alloc_phrase)
                {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        "item" | "unique" | "flask" | "charm" | "jewel" => {
            for item in &spec.items {
                let equipped_or_socketed = item.slot.as_deref().is_some_and(|s| !s.is_empty())
                    || spec.tree.jewels.values().any(|k| k == &item.key);
                if !equipped_or_socketed {
                    continue;
                }
                let (_rarity, title, base) = parse_raw_item_header(&item.raw);
                if item.key.eq_ignore_ascii_case(target)
                    || item
                        .slot
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(target))
                    || title
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case(target))
                    || base
                        .as_deref()
                        .is_some_and(|b| b.eq_ignore_ascii_case(target))
                {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        _ => Ok(false),
    }
}

fn claim_matches_item(claim: &UptimeClaim, item_key: &str, slot: &str) -> bool {
    let var = claim.var.trim();
    let var_lower = var.to_ascii_lowercase();
    let key_lower = item_key.to_ascii_lowercase();
    let slot_lower = slot.to_ascii_lowercase();
    let slot_compact = slot_lower.replace(' ', "");
    let source_kind = claim.source.kind.trim().to_ascii_lowercase();
    let source_id = strip_canonical_entity_prefix(&source_kind, &claim.source.id);

    var_lower == key_lower
        || var_lower == slot_lower
        || var_lower == format!("flask:{key_lower}")
        || var_lower == format!("charm:{key_lower}")
        || var_lower == format!("slot:{slot_lower}")
        || var_lower == format!("use{slot_compact}")
        || (source_id.eq_ignore_ascii_case(item_key)
            && matches!(source_kind.as_str(), "flask" | "charm"))
}

fn is_claim_for_flask_or_charm(spec: &BuildSpec, claim: &UptimeClaim) -> bool {
    spec.items.iter().any(|item| {
        item.slot
            .as_deref()
            .is_some_and(|slot| is_flask_or_charm_slot(slot) && claim_matches_item(claim, &item.key, slot))
    })
}

fn collect_conditional_review(
    spec: &BuildSpec,
    graph: &PassiveGraph,
    db: &IndexDb,
) -> Result<Vec<ConditionalEntityReview>> {
    let mut out: Vec<ConditionalEntityReview> = Vec::new();

    // 1. Inspect allocated passives in class/ascendancy resolved scope.
    let mut passive_ids: BTreeSet<u32> = BTreeSet::new();
    passive_ids.extend(spec.tree.nodes.iter().copied());
    passive_ids.extend(spec.tree.weapon_set_1.iter().copied());
    passive_ids.extend(spec.tree.weapon_set_2.iter().copied());
    passive_ids.extend(spec.tree.weapon_set_3.iter().copied());

    let cls_scope = if spec.character.ascendancy.is_empty() {
        Some(spec.character.class.as_str())
    } else {
        Some(spec.character.ascendancy.as_str())
    };
    for nid in passive_ids {
        // Prefer inspect_node from db to reflect class overridePairs and exact DB stats.
        let nid_str = nid.to_string();
        let (name, stats) = match db.inspect_node(&nid_str, cls_scope) {
            Ok(insp) => (insp.name, insp.stats),
            Err(_) => {
                if let Some(node) = graph.resolve_node(
                    nid,
                    Some(spec.character.class.as_str()),
                    if spec.character.ascendancy.is_empty() {
                        None
                    } else {
                        Some(spec.character.ascendancy.as_str())
                    },
                ) {
                    (node.name.clone(), node.stats.clone())
                } else {
                    continue;
                }
            }
        };
        let cond_lines: Vec<String> = stats
            .into_iter()
            .filter(|line| is_conditional_stat_line(line))
            .collect();
        if !cond_lines.is_empty() {
            out.push(ConditionalEntityReview {
                kind: "passive".to_string(),
                id: nid_str,
                name,
                conditional_lines: cond_lines,
            });
        }
    }

    // 2. Inspect enabled support gems via `data/poe2.db`.
    let mut seen_supports: BTreeSet<String> = BTreeSet::new();
    for group in &spec.skills {
        if !group.enabled {
            continue;
        }
        for gem in &group.gems {
            if !gem.enabled || !seen_supports.insert(gem.id.clone()) {
                continue;
            }
            if let Some(row) = db.get_entity("support", &gem.id, "")? {
                let mut lines: Vec<String> = Vec::new();
                if let Some(desc) = row.json.get("description").and_then(serde_json::Value::as_str)
                    && is_conditional_stat_line(desc)
                {
                    lines.push(desc.to_string());
                }
                if let Some(cov) = row
                    .json
                    .get("coverage_lines")
                    .and_then(serde_json::Value::as_array)
                {
                    for item in cov {
                        if let Some(l) = item.get("line").and_then(serde_json::Value::as_str)
                            && is_conditional_stat_line(l)
                            && !lines.iter().any(|existing| existing == l)
                        {
                            lines.push(l.replace('\n', " "));
                        }
                    }
                }
                if let Some(skill_id) = row
                    .json
                    .get("granted_effect_id")
                    .and_then(serde_json::Value::as_str)
                    && let Some(skill_row) = db.get_entity("skill", skill_id, "")?
                {
                    if let Some(desc) = skill_row
                        .json
                        .get("description")
                        .and_then(serde_json::Value::as_str)
                        && is_conditional_stat_line(desc)
                        && !lines.iter().any(|existing| existing == desc)
                    {
                        lines.push(desc.to_string());
                    }
                    if let Some(cov) = skill_row
                        .json
                        .get("coverage_lines")
                        .and_then(serde_json::Value::as_array)
                    {
                        for item in cov {
                            if let Some(l) = item.get("line").and_then(serde_json::Value::as_str)
                                && is_conditional_stat_line(l)
                            {
                                let clean = l.replace('\n', " ");
                                if !lines.contains(&clean) {
                                    lines.push(clean);
                                }
                            }
                        }
                    }
                }
                if !lines.is_empty() {
                    out.push(ConditionalEntityReview {
                        kind: "support".to_string(),
                        id: row.id,
                        name: row.name,
                        conditional_lines: lines,
                    });
                }
            }
        }
    }

    Ok(out)
}

fn is_conditional_stat_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "if you",
        "if you've",
        "while ",
        "when you",
        "recently",
        "on low life",
        "on full life",
        "against enemies",
        "against targets",
        "against rare",
        "against unique",
        "on hit",
        "on kill",
        "on critical",
        "while stationary",
        "while moving",
        "while surrounded",
        "in your presence",
        "after spending",
        "if your hits",
    ];
    PATTERNS.iter().any(|pat| lower.contains(pat))
}

fn pob_value_matches_i64(val: &PobConfigValue, expected: i64) -> bool {
    match val {
        PobConfigValue::Number(n) => (*n - expected as f64).abs() < 1e-6,
        _ => false,
    }
}

fn spec_value_matches_i64(val: &SpecConfigValue, expected: i64) -> bool {
    match val {
        SpecConfigValue::Int(i) => *i == expected,
        SpecConfigValue::Float(f) => (*f - expected as f64).abs() < 1e-6,
        _ => false,
    }
}

fn pob_value_matches_str(val: &PobConfigValue, expected: &str) -> bool {
    match val {
        PobConfigValue::String(s) => s == expected,
        _ => false,
    }
}

fn spec_value_matches_str(val: &SpecConfigValue, expected: &str) -> bool {
    match val {
        SpecConfigValue::String(s) => s == expected,
        _ => false,
    }
}

fn pob_value_matches_bool(val: &PobConfigValue, expected: bool) -> bool {
    match val {
        PobConfigValue::Bool(b) => *b == expected,
        _ => false,
    }
}

fn spec_value_matches_bool(val: &SpecConfigValue, expected: bool) -> bool {
    match val {
        SpecConfigValue::Bool(b) => *b == expected,
        _ => false,
    }
}

fn is_falsy_spec_val(val: &SpecConfigValue) -> bool {
    match val {
        SpecConfigValue::Bool(b) => !*b,
        SpecConfigValue::Int(i) => *i == 0,
        SpecConfigValue::Float(f) => *f == 0.0,
        SpecConfigValue::String(s) => s.is_empty() || s.eq_ignore_ascii_case("None"),
    }
}
