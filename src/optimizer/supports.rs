use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::buildspec::{BuildSpec, SkillGroup, buildspec_to_xml};
use crate::copilot::MetricDelta;
use crate::db::{CoverageOverallStatus, CoverageRow, IndexDb, summarize_coverage};
use crate::guardrails::{MilestonesFile, OutputKeyRegistry};
use crate::pob::{EvalOutput, MutateOp, OutputScalar, PobSupervisor};

/// Primary DPS metric used to rank candidate support gems (§6.10).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportRankMetric {
    /// Rank by `CombinedDPS` of the targeted socket group (default).
    #[default]
    CombinedDps,
    /// Rank by build-wide `FullDPS`.
    FullDps,
    /// Rank by hit `TotalDPS`.
    TotalDps,
    /// Rank by damage-over-time `TotalDotDPS`.
    TotalDotDps,
}

/// Options controlling [`rank_supports`].
#[derive(Debug, Clone)]
pub struct SupportRankOptions {
    /// Override milestone (`act1`, `act3`, `act6`, `early-maps`, `endgame`).
    pub milestone: Option<String>,
    /// 1-based socket group index in `spec.skills` to rank supports for (default: `1`).
    pub group_index: usize,
    /// Optional 1-based gem index inside the target socket group to replace.
    /// `None` appends a new support gem to the end of the socket group.
    pub replace_gem_index: Option<usize>,
    /// Optional weapon set (`1..=3`); defaults to the socket group's first active weapon set.
    pub weapon_set: Option<u8>,
    /// Primary ranking metric (default: `CombinedDps`).
    pub metric: SupportRankMetric,
    /// Maximum number of ranked supports returned (`0` = return all evaluated). Default: `25`.
    pub top_n: usize,
    /// Optional explicit subset of support `gameId`s to evaluate (`None` = every PoB2-accepted
    /// support in `data/poe2.db`).
    pub candidate_support_ids: Option<Vec<String>>,
    /// Skip supports already socketed in the target group or sharing a `gem_family` with an
    /// existing non-replaced support in that group (default: `true`).
    pub skip_same_family: bool,
    /// Exclude conditional-padding supports from `rankings` (default: `false`; conditional
    /// supports remain visible and are explicitly flagged via `conditional_padding`).
    pub exclude_conditional: bool,
    /// Exclude supports whose PoB2 coverage has unsupported lines (default: `false`;
    /// unsupported lines are surfaced in `unsupported_lines`).
    pub exclude_unverified_coverage: bool,
    /// Optional override for support gem level (defaults to each support's `natural_max_level`,
    /// which is 1 for PoE 2 supports).
    pub level: Option<u32>,
    /// Support gem quality (default: `0`).
    pub quality: u32,
}

impl Default for SupportRankOptions {
    fn default() -> Self {
        Self {
            milestone: None,
            group_index: 1,
            replace_gem_index: None,
            weapon_set: None,
            metric: SupportRankMetric::CombinedDps,
            top_n: 25,
            candidate_support_ids: None,
            skip_same_family: true,
            exclude_conditional: false,
            exclude_unverified_coverage: false,
            level: None,
            quality: 0,
        }
    }
}

/// Support gem metadata loaded from `data/poe2.db` for compatibility filtering & conditional flags.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SupportCandidate {
    pub gem_id: String,
    pub pob_id: String,
    pub variant_id: Option<String>,
    pub granted_effect_id: String,
    pub name: String,
    pub gem_families: Vec<String>,
    pub tier: Option<f64>,
    pub natural_max_level: u32,
    pub require_skill_types: Vec<String>,
    pub exclude_skill_types: Vec<String>,
    pub add_skill_types: Vec<String>,
    #[serde(default)]
    pub ignore_minion_types: bool,
    #[serde(default)]
    pub support_gems_only: bool,
    #[serde(default)]
    pub cannot_be_supported: bool,
    #[serde(default)]
    pub is_trigger: bool,
    pub description: String,
    pub conditional_padding: bool,
    pub conditional_lines: Vec<String>,
    pub coverage_status: CoverageOverallStatus,
    pub index_unsupported_lines: Vec<String>,
}

/// Result of pre-filtering `data/poe2.db` supports against a socket group using PoB2's exact
/// `CalcTools.lua` / `CalcActiveSkill.lua` type-expression compatibility rules.
#[derive(Debug, Clone)]
pub struct CompatibleSupportsScan {
    pub total_supports_in_db: usize,
    pub active_skill_ids: Vec<String>,
    pub effective_skill_types: BTreeSet<String>,
    pub compatible: Vec<SupportCandidate>,
    pub skipped_existing_or_family_count: usize,
    pub skipped_incompatible_count: usize,
    pub skipped_overlay_only_count: usize,
}

/// Single evaluated support gem with exact Tier B PoB2 deltas and anti-padding flags.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SupportEvaluation {
    pub rank: usize,
    pub gem_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_id: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gem_families: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<f64>,
    pub full_dps: MetricDelta,
    pub combined_dps: MetricDelta,
    pub total_dps: MetricDelta,
    pub total_dot_dps: MetricDelta,
    pub spirit: MetricDelta,
    pub spirit_unreserved: MetricDelta,
    /// Positive value means this support increases Spirit reservation / cost.
    pub spirit_cost_delta: f64,
    pub mana_cost: MetricDelta,
    pub mana_per_second_cost: MetricDelta,
    pub mana_unreserved: MetricDelta,
    pub req_str: MetricDelta,
    pub req_dex: MetricDelta,
    pub req_int: MetricDelta,
    pub str_val: f64,
    pub dex_val: f64,
    pub int_val: f64,
    pub attributes_met_after: bool,
    pub spirit_non_negative_after: bool,
    pub mana_non_negative_after: bool,
    pub conditional_padding: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditional_lines: Vec<String>,
    pub coverage_status: CoverageOverallStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsupported_lines: Vec<String>,
    pub score: f64,
}

/// Complete report returned by [`rank_supports`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupportRankReport {
    pub milestone: String,
    pub group_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_label: Option<String>,
    pub active_skill_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace_gem_index: Option<usize>,
    pub weapon_set: u8,
    pub metric: SupportRankMetric,
    pub total_supports_in_db: usize,
    pub compatible_count: usize,
    pub evaluated_count: usize,
    pub skipped_existing_or_family_count: usize,
    pub skipped_incompatible_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_errors: Vec<String>,
    pub baseline_full_dps: f64,
    pub baseline_combined_dps: f64,
    pub baseline_spirit_unreserved: f64,
    pub baseline_mana_per_second_cost: f64,
    pub rankings: Vec<SupportEvaluation>,
}

/// Exact Rust port of PoB2's `calcLib.doesTypeExpressionMatch` (`Modules/CalcTools.lua:81-105`).
///
/// Evaluates a postfix boolean expression over `SkillType` names with `"OR"`, `"AND"`, and `"NOT"`
/// operators against `skill_types` (and optional `minion_types`). Any truthy value left on the
/// stack at the end produces `true`.
pub fn does_type_expression_match(
    check_types: &[String],
    skill_types: &BTreeSet<String>,
    minion_types: Option<&BTreeSet<String>>,
) -> bool {
    let mut stack: Vec<bool> = Vec::with_capacity(check_types.len());
    for token in check_types {
        match token.as_str() {
            "OR" => {
                if let (Some(rhs), Some(lhs)) = (stack.pop(), stack.pop()) {
                    stack.push(lhs || rhs);
                }
            }
            "AND" => {
                if let (Some(rhs), Some(lhs)) = (stack.pop(), stack.pop()) {
                    stack.push(lhs && rhs);
                }
            }
            "NOT" => {
                if let Some(top) = stack.last_mut() {
                    *top = !*top;
                }
            }
            skill_type => {
                let matched = skill_types.contains(skill_type)
                    || minion_types.is_some_and(|m| m.contains(skill_type));
                stack.push(matched);
            }
        }
    }
    stack.into_iter().any(|v| v)
}

fn matches_support_type_rules(
    require_skill_types: &[String],
    exclude_skill_types: &[String],
    ignore_minion_types: bool,
    effective_skill_types: &BTreeSet<String>,
    effective_minion_types: Option<&BTreeSet<String>>,
) -> bool {
    if !exclude_skill_types.is_empty()
        && does_type_expression_match(exclude_skill_types, effective_skill_types, None)
    {
        return false;
    }
    if require_skill_types.is_empty() {
        return true;
    }
    let minion_types = if ignore_minion_types {
        None
    } else {
        effective_minion_types
    };
    does_type_expression_match(require_skill_types, effective_skill_types, minion_types)
}

/// Checks whether `support` can support an active skill with `effective_skill_types` (and optional
/// `effective_minion_types`), mirroring `calcLib.canGrantedEffectSupportActiveSkill`
/// (`Modules/CalcTools.lua:108-133`).
pub fn can_support_skill_types(
    support: &SupportCandidate,
    effective_skill_types: &BTreeSet<String>,
    effective_minion_types: Option<&BTreeSet<String>>,
) -> bool {
    matches_support_type_rules(
        &support.require_skill_types,
        &support.exclude_skill_types,
        support.ignore_minion_types,
        effective_skill_types,
        effective_minion_types,
    )
}

struct ActiveEffectContext {
    effective_skill_types: BTreeSet<String>,
    minion_skill_types: BTreeSet<String>,
    cannot_be_supported: bool,
    has_gem_data: bool,
    is_player_actor: bool,
}

impl ActiveEffectContext {
    fn from_json(obj: &JsonValue, has_gem_data: bool) -> Self {
        Self {
            effective_skill_types: extract_string_array(obj.get("skill_types"))
                .into_iter()
                .collect(),
            minion_skill_types: extract_string_array(obj.get("minion_skill_types"))
                .into_iter()
                .collect(),
            cannot_be_supported: obj
                .get("cannot_be_supported")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false),
            has_gem_data,
            is_player_actor: true,
        }
    }
}

struct GroupSupportRule {
    require_skill_types: Vec<String>,
    exclude_skill_types: Vec<String>,
    add_skill_types: Vec<String>,
    ignore_minion_types: bool,
    support_gems_only: bool,
    is_trigger: bool,
}

impl From<&SupportCandidate> for GroupSupportRule {
    fn from(s: &SupportCandidate) -> Self {
        Self {
            require_skill_types: s.require_skill_types.clone(),
            exclude_skill_types: s.exclude_skill_types.clone(),
            add_skill_types: s.add_skill_types.clone(),
            ignore_minion_types: s.ignore_minion_types,
            support_gems_only: s.support_gems_only,
            is_trigger: s.is_trigger,
        }
    }
}

fn can_support_flags_and_types(
    require_skill_types: &[String],
    exclude_skill_types: &[String],
    ignore_minion_types: bool,
    support_gems_only: bool,
    is_trigger: bool,
    active: &ActiveEffectContext,
) -> bool {
    if active.cannot_be_supported {
        return false;
    }
    if support_gems_only && !active.has_gem_data {
        return false;
    }
    if is_trigger && !active.is_player_actor {
        return false;
    }
    let minion_types = if active.minion_skill_types.is_empty() {
        None
    } else {
        Some(&active.minion_skill_types)
    };
    matches_support_type_rules(
        require_skill_types,
        exclude_skill_types,
        ignore_minion_types,
        &active.effective_skill_types,
        minion_types,
    )
}

fn can_rule_support_active(rule: &GroupSupportRule, active: &ActiveEffectContext) -> bool {
    can_support_flags_and_types(
        &rule.require_skill_types,
        &rule.exclude_skill_types,
        rule.ignore_minion_types,
        rule.support_gems_only,
        rule.is_trigger,
        active,
    )
}

fn can_support_active_effect(support: &SupportCandidate, active: &ActiveEffectContext) -> bool {
    can_support_flags_and_types(
        &support.require_skill_types,
        &support.exclude_skill_types,
        support.ignore_minion_types,
        support.support_gems_only,
        support.is_trigger,
        active,
    )
}

fn collect_active_entity_effects(
    entity_json: &JsonValue,
    has_gem_data: bool,
    active_effects: &mut Vec<ActiveEffectContext>,
    group_support_rules: &mut Vec<GroupSupportRule>,
) {
    if let Some(ge_list) = entity_json
        .get("granted_effects")
        .and_then(JsonValue::as_array)
        && !ge_list.is_empty()
    {
        for ge in ge_list {
            let is_support = ge
                .get("is_support")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            if is_support {
                group_support_rules.push(GroupSupportRule {
                    require_skill_types: extract_string_array(ge.get("require_skill_types")),
                    exclude_skill_types: extract_string_array(ge.get("exclude_skill_types")),
                    add_skill_types: extract_string_array(ge.get("add_skill_types")),
                    ignore_minion_types: ge
                        .get("ignore_minion_types")
                        .and_then(JsonValue::as_bool)
                        .unwrap_or(false),
                    support_gems_only: ge
                        .get("support_gems_only")
                        .and_then(JsonValue::as_bool)
                        .unwrap_or(false),
                    is_trigger: ge
                        .get("is_trigger")
                        .and_then(JsonValue::as_bool)
                        .unwrap_or(false),
                });
            } else {
                active_effects.push(ActiveEffectContext::from_json(ge, has_gem_data));
            }
        }
        return;
    }

    active_effects.push(ActiveEffectContext::from_json(entity_json, has_gem_data));
}

/// Scans `data/poe2.db` for every PoB2-backed support gem that can legally support at least one
/// active skill effect in `group`, evaluating each active effect independently (fixing Meta /
/// multi-active groups and minion skills) with `add_skill_types` fixed-point resolution
/// (`CalcActiveSkill.lua:185-211`) and `gem_family` deduplication (`CalcSetup.lua:598`).
pub fn compatible_supports_for_group(
    db: &IndexDb,
    group: &SkillGroup,
    replace_gem_index: Option<usize>,
    skip_same_family: bool,
) -> Result<CompatibleSupportsScan> {
    // 1. Load all supports and their coverage rows from `data/poe2.db`.
    let all_supports = load_all_supports_from_db(db)?;
    let total_supports_in_db = all_supports.len();
    let supports_by_id: BTreeMap<String, &SupportCandidate> = all_supports
        .iter()
        .map(|s| (s.gem_id.clone(), s))
        .collect();

    // 2. Partition existing enabled gems in `group` into per-effect active contexts and support rules.
    let mut active_skill_ids: Vec<String> = Vec::new();
    let mut active_effects: Vec<ActiveEffectContext> = Vec::new();
    let mut existing_support_ids: BTreeSet<String> = BTreeSet::new();
    let mut existing_families: BTreeSet<String> = BTreeSet::new();
    let mut group_support_rules: Vec<GroupSupportRule> = Vec::new();

    for (idx, gem) in group.gems.iter().enumerate() {
        let gem_index_1based = idx + 1;
        if !gem.enabled {
            continue;
        }
        if replace_gem_index == Some(gem_index_1based) {
            continue;
        }

        if !gem.id.is_empty()
            && let Some(&sup) = supports_by_id.get(&gem.id)
        {
            existing_support_ids.insert(gem.id.clone());
            for fam in &sup.gem_families {
                existing_families.insert(fam.to_ascii_lowercase());
            }
            group_support_rules.push(GroupSupportRule::from(sup));
        } else if !gem.id.is_empty()
            && let Some(gem_row) = db.get_entity("gem", &gem.id, "")?
        {
            active_skill_ids.push(gem.id.clone());
            let from_item = gem_row
                .json
                .get("from_item")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            collect_active_entity_effects(
                &gem_row.json,
                !from_item,
                &mut active_effects,
                &mut group_support_rules,
            );
        } else {
            let skill_lookup_id = gem
                .skill_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| (!gem.id.is_empty()).then_some(gem.id.as_str()));
            if let Some(sid) = skill_lookup_id
                && let Some(skill_row) = db.get_entity("skill", sid, "")?
            {
                active_skill_ids.push(if gem.id.is_empty() {
                    sid.to_string()
                } else {
                    gem.id.clone()
                });
                collect_active_entity_effects(
                    &skill_row.json,
                    false,
                    &mut active_effects,
                    &mut group_support_rules,
                );
            }
        }
    }

    if active_skill_ids.is_empty() || active_effects.is_empty() {
        bail!("socket group contains no enabled active skill gem found in data/poe2.db");
    }

    // 3. Apply `add_skill_types` per active effect using the same fixed-point loop as
    //    `CalcActiveSkill.lua:185-211` (so Meta internal supports tag the triggered spell, not
    //    the Meta skill itself).
    let mut effective_skill_types: BTreeSet<String> = BTreeSet::new();
    for active in &mut active_effects {
        let mut pending: Vec<usize> = (0..group_support_rules.len()).collect();
        loop {
            let mut changed = false;
            let mut still_pending = Vec::new();
            for idx in pending {
                let rule = &group_support_rules[idx];
                if can_rule_support_active(rule, active) {
                    for added in &rule.add_skill_types {
                        if active.effective_skill_types.insert(added.clone()) {
                            changed = true;
                        }
                    }
                } else {
                    still_pending.push(idx);
                }
            }
            pending = still_pending;
            if !changed {
                break;
            }
        }
        effective_skill_types.extend(active.effective_skill_types.iter().cloned());
    }

    // 4. Filter all supports in `data/poe2.db` down to PoB2-accepted legal candidates.
    let mut compatible: Vec<SupportCandidate> = Vec::new();
    let mut skipped_existing_or_family_count = 0usize;
    let mut skipped_incompatible_count = 0usize;
    let mut skipped_overlay_only_count = 0usize;

    for sup in all_supports {
        if sup.pob_id.is_empty() {
            skipped_overlay_only_count += 1;
            continue;
        }
        if skip_same_family {
            let dup_id = existing_support_ids.contains(&sup.gem_id);
            let dup_family = sup
                .gem_families
                .iter()
                .any(|f| existing_families.contains(&f.to_ascii_lowercase()));
            if dup_id || dup_family {
                skipped_existing_or_family_count += 1;
                continue;
            }
        }
        if active_effects
            .iter()
            .any(|active| can_support_active_effect(&sup, active))
        {
            compatible.push(sup);
        } else {
            skipped_incompatible_count += 1;
        }
    }

    compatible.sort_by(|a, b| a.gem_id.cmp(&b.gem_id));

    Ok(CompatibleSupportsScan {
        total_supports_in_db,
        active_skill_ids,
        effective_skill_types,
        compatible,
        skipped_existing_or_family_count,
        skipped_incompatible_count,
        skipped_overlay_only_count,
    })
}

/// Tests every PoB2-accepted support gem for a single socket group via Tier B `mutate`
/// (`MutateOp::SwapGem`) and reports exact DPS, Spirit, Mana, and attribute deltas plus
/// conditional-padding and coverage flags (§6.10).
#[allow(clippy::too_many_arguments)]
pub fn rank_supports(
    sup: &mut PobSupervisor,
    db: &IndexDb,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    spec: &BuildSpec,
    opts: &SupportRankOptions,
) -> Result<SupportRankReport> {
    if opts.group_index == 0 || opts.group_index > spec.skills.len() {
        bail!(
            "group_index {} is out of range (spec has {} socket groups; 1-based)",
            opts.group_index,
            spec.skills.len()
        );
    }

    let group = &spec.skills[opts.group_index - 1];
    if !group.enabled {
        bail!(
            "socket group {} ({:?}) is disabled; enable it before ranking supports",
            opts.group_index,
            group.label
        );
    }

    if let Some(rep_idx) = opts.replace_gem_index
        && (rep_idx == 0 || rep_idx > group.gems.len())
    {
        bail!(
            "replace_gem_index {} is out of range for socket group {} ({} gems; 1-based)",
            rep_idx,
            opts.group_index,
            group.gems.len()
        );
    }

    let effective_milestone = opts
        .milestone
        .as_deref()
        .or_else(|| {
            let m = spec.meta.milestone.trim();
            if m.is_empty() { None } else { Some(m) }
        })
        .unwrap_or(&milestones.default_milestone);
    let milestone_profile = milestones.get(effective_milestone)?;
    let milestone_ctx = milestone_profile.to_milestone_context();

    let weapon_set = opts.weapon_set.unwrap_or_else(|| {
        group
            .sets
            .first()
            .copied()
            .unwrap_or(spec.character.weapon_set)
            .clamp(1, 3)
    });

    // Scan compatible supports via `data/poe2.db`.
    let scan = compatible_supports_for_group(db, group, opts.replace_gem_index, opts.skip_same_family)?;
    let compatible_count = scan.compatible.len();

    let filter_ids: Option<BTreeSet<String>> = opts
        .candidate_support_ids
        .as_ref()
        .map(|ids| ids.iter().cloned().collect());

    let candidates: Vec<SupportCandidate> = scan
        .compatible
        .into_iter()
        .filter(|c| {
            if let Some(ref allowed) = filter_ids
                && !allowed.contains(&c.gem_id)
            {
                return false;
            }
            if opts.exclude_conditional && c.conditional_padding {
                return false;
            }
            if opts.exclude_unverified_coverage
                && !matches!(
                    c.coverage_status,
                    CoverageOverallStatus::Full | CoverageOverallStatus::NoLines
                )
            {
                return false;
            }
            true
        })
        .collect();

    // Load a working clone with `character.weapon_set = weapon_set` and
    // `character.main_socket_group = group_index` so every `sup.eval(Some(weapon_set), Some(group_index))`
    // hits the fast `build.calcsTab.mainOutput` path with zero extra `GetMiscCalculator` call!
    let mut eval_spec = spec.clone();
    eval_spec.character.weapon_set = weapon_set;
    eval_spec.character.main_socket_group = opts.group_index as u32;

    let base_xml = buildspec_to_xml(&eval_spec, &milestone_ctx)
        .context("failed to render BuildSpec XML for support ranker")?;
    sup.load_xml(&base_xml)
        .context("failed to load BuildSpec into PoB2 worker for support ranker")?;

    let base_eval = sup
        .eval(Some(weapon_set), Some(opts.group_index))
        .context("failed to evaluate baseline build for support ranker")?;
    let base_snap = SupportMetrics::from_eval(keys, &base_eval)?;

    // Target 1-based gem slot for `MutateOp::SwapGem`:
    // - Replacing an existing gem -> overwrite `rep_idx` in place.
    // - Appending a new support -> first candidate appends at `group.gems.len() + 1`, and every
    //   subsequent candidate overwrites that same slot in place!
    let target_gem_index = opts.replace_gem_index.unwrap_or(group.gems.len() + 1);
    let mut slot_populated = opts.replace_gem_index.is_some();

    let mut rankings: Vec<SupportEvaluation> = Vec::with_capacity(candidates.len());
    let mut skipped_errors: Vec<String> = Vec::new();

    for cand in &candidates {
        let level = opts.level.unwrap_or_else(|| cand.natural_max_level.max(1));
        let op = MutateOp::SwapGem {
            group_index: opts.group_index,
            gem_index: target_gem_index,
            gem_id: Some(cand.gem_id.clone()),
            level: Some(level),
            quality: Some(opts.quality),
            enabled: Some(true),
            variant_id: cand.variant_id.clone(),
        };

        let mut_res = match sup.mutate(op) {
            Ok(res) => {
                slot_populated = true;
                res
            }
            Err(err) => {
                skipped_errors.push(format!("{} ({}): {err}", cand.name, cand.gem_id));
                // Supervisor automatically restarts & reloads `base_xml` on error/mismatch,
                // so the appended slot is no longer populated.
                slot_populated = opts.replace_gem_index.is_some();
                continue;
            }
        };

        let cand_eval = match sup.eval(Some(weapon_set), Some(opts.group_index)) {
            Ok(ev) => ev,
            Err(err) => {
                skipped_errors.push(format!("{} ({}): eval failed: {err}", cand.name, cand.gem_id));
                slot_populated = opts.replace_gem_index.is_some();
                let _ = sup.load_xml(&base_xml);
                continue;
            }
        };

        let cand_snap = SupportMetrics::from_eval(keys, &cand_eval)?;

        // Combine static `data/poe2.db` unsupported lines with live Q8 runtime coverage reported
        // by PoB2 for the mutated slot.
        let mut unsupported_lines = cand.index_unsupported_lines.clone();
        for gcov in &mut_res.applied_state.coverage.gems {
            if gcov.group_index == opts.group_index && gcov.gem_index == target_gem_index {
                for uline in &gcov.unsupported_lines {
                    if !unsupported_lines.contains(&uline.line) {
                        unsupported_lines.push(uline.line.clone());
                    }
                }
            }
        }
        let coverage_status = if !unsupported_lines.is_empty()
            && matches!(
                cand.coverage_status,
                CoverageOverallStatus::Full | CoverageOverallStatus::NoLines
            ) {
            CoverageOverallStatus::Partial
        } else {
            cand.coverage_status
        };

        let full_dps = MetricDelta::compute(base_snap.full_dps, cand_snap.full_dps);
        let combined_dps = MetricDelta::compute(base_snap.combined_dps, cand_snap.combined_dps);
        let total_dps = MetricDelta::compute(base_snap.total_dps, cand_snap.total_dps);
        let total_dot_dps = MetricDelta::compute(base_snap.total_dot_dps, cand_snap.total_dot_dps);

        let spirit = MetricDelta::compute(base_snap.spirit, cand_snap.spirit);
        let spirit_unreserved =
            MetricDelta::compute(base_snap.spirit_unreserved, cand_snap.spirit_unreserved);
        let spirit_cost_delta = -(spirit_unreserved.delta);

        let mana_cost = MetricDelta::compute(base_snap.mana_cost, cand_snap.mana_cost);
        let mana_per_second_cost = MetricDelta::compute(
            base_snap.mana_per_second_cost,
            cand_snap.mana_per_second_cost,
        );
        let mana_unreserved =
            MetricDelta::compute(base_snap.mana_unreserved, cand_snap.mana_unreserved);

        let req_str = MetricDelta::compute(base_snap.req_str, cand_snap.req_str);
        let req_dex = MetricDelta::compute(base_snap.req_dex, cand_snap.req_dex);
        let req_int = MetricDelta::compute(base_snap.req_int, cand_snap.req_int);

        let attributes_met_after = cand_snap.str_val + 1e-6 >= cand_snap.req_str
            && cand_snap.dex_val + 1e-6 >= cand_snap.req_dex
            && cand_snap.int_val + 1e-6 >= cand_snap.req_int;
        let spirit_non_negative_after = cand_snap.spirit_unreserved >= -1e-6;
        let mana_non_negative_after = cand_snap.mana_unreserved >= -1e-6;

        let score = compute_support_score(
            opts.metric,
            &full_dps,
            &combined_dps,
            &total_dps,
            &total_dot_dps,
        );

        rankings.push(SupportEvaluation {
            rank: 0,
            gem_id: cand.gem_id.clone(),
            variant_id: cand.variant_id.clone(),
            name: cand.name.clone(),
            gem_families: cand.gem_families.clone(),
            tier: cand.tier,
            full_dps,
            combined_dps,
            total_dps,
            total_dot_dps,
            spirit,
            spirit_unreserved,
            spirit_cost_delta,
            mana_cost,
            mana_per_second_cost,
            mana_unreserved,
            req_str,
            req_dex,
            req_int,
            str_val: cand_snap.str_val,
            dex_val: cand_snap.dex_val,
            int_val: cand_snap.int_val,
            attributes_met_after,
            spirit_non_negative_after,
            mana_non_negative_after,
            conditional_padding: cand.conditional_padding,
            conditional_lines: cand.conditional_lines.clone(),
            coverage_status,
            unsupported_lines,
            score,
        });
    }

    // Cleanly restore original socket group in worker state.
    if opts.replace_gem_index.is_some() {
        let _ = sup.load_xml(&base_xml);
    } else if slot_populated {
        let _ = sup.mutate(MutateOp::SwapGem {
            group_index: opts.group_index,
            gem_index: target_gem_index,
            gem_id: None,
            level: None,
            quality: None,
            enabled: None,
            variant_id: None,
        });
    }

    let evaluated_count = rankings.len();

    // Deterministic sort: real DPS delta desc, full DPS delta desc, lower Spirit cost asc, gem_id asc.
    rankings.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.full_dps.delta.total_cmp(&a.full_dps.delta))
            .then_with(|| a.spirit_cost_delta.total_cmp(&b.spirit_cost_delta))
            .then_with(|| a.gem_id.cmp(&b.gem_id))
    });

    if opts.top_n > 0 && rankings.len() > opts.top_n {
        rankings.truncate(opts.top_n);
    }
    for (idx, item) in rankings.iter_mut().enumerate() {
        item.rank = idx + 1;
    }

    Ok(SupportRankReport {
        milestone: effective_milestone.to_string(),
        group_index: opts.group_index,
        group_label: group.label.clone(),
        active_skill_ids: scan.active_skill_ids,
        replace_gem_index: opts.replace_gem_index,
        weapon_set,
        metric: opts.metric,
        total_supports_in_db: scan.total_supports_in_db,
        compatible_count,
        evaluated_count,
        skipped_existing_or_family_count: scan.skipped_existing_or_family_count,
        skipped_incompatible_count: scan.skipped_incompatible_count,
        skipped_errors,
        baseline_full_dps: base_snap.full_dps,
        baseline_combined_dps: base_snap.combined_dps,
        baseline_spirit_unreserved: base_snap.spirit_unreserved,
        baseline_mana_per_second_cost: base_snap.mana_per_second_cost,
        rankings,
    })
}

// ---------------------------------------------------------------------------
// Internal DB loading, conditional-padding flagging, and metric extraction
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct SupportMetrics {
    full_dps: f64,
    combined_dps: f64,
    total_dps: f64,
    total_dot_dps: f64,
    spirit: f64,
    spirit_unreserved: f64,
    mana_cost: f64,
    mana_per_second_cost: f64,
    mana_unreserved: f64,
    str_val: f64,
    dex_val: f64,
    int_val: f64,
    req_str: f64,
    req_dex: f64,
    req_int: f64,
}

impl SupportMetrics {
    fn from_eval(keys: &OutputKeyRegistry, eval: &EvalOutput) -> Result<Self> {
        let player_combined = keys.optional_f64(eval, "CombinedDPS")?.unwrap_or(0.0);
        let player_total = keys.optional_f64(eval, "TotalDPS")?.unwrap_or(0.0);
        let player_dot = keys.optional_f64(eval, "TotalDotDPS")?.unwrap_or(0.0);

        let (combined_dps, total_dps, total_dot_dps) = if player_combined.abs() <= 1e-9
            && player_total.abs() <= 1e-9
            && player_dot.abs() <= 1e-9
            && let Some(minion) = eval.minion_outputs.as_ref()
        {
            let m_total = minion_optional_f64(keys, minion, "TotalDPS")?.unwrap_or(0.0);
            let m_dot = minion_optional_f64(keys, minion, "TotalDotDPS")?.unwrap_or(0.0);
            let m_combined =
                minion_optional_f64(keys, minion, "CombinedDPS")?.unwrap_or(m_total + m_dot);
            (m_combined, m_total, m_dot)
        } else {
            (player_combined, player_total, player_dot)
        };

        Ok(Self {
            full_dps: keys.optional_f64(eval, "FullDPS")?.unwrap_or(0.0),
            combined_dps,
            total_dps,
            total_dot_dps,
            spirit: keys.require_f64(eval, "Spirit")?,
            spirit_unreserved: keys.require_f64(eval, "SpiritUnreserved")?,
            mana_cost: keys.optional_f64(eval, "ManaCost")?.unwrap_or(0.0),
            mana_per_second_cost: keys.optional_f64(eval, "ManaPerSecondCost")?.unwrap_or(0.0),
            mana_unreserved: keys.require_f64(eval, "ManaUnreserved")?,
            str_val: keys.require_f64(eval, "Str")?,
            dex_val: keys.require_f64(eval, "Dex")?,
            int_val: keys.require_f64(eval, "Int")?,
            req_str: keys.require_f64_with_fallback(eval, "ReqStr", "ReqStrString")?,
            req_dex: keys.require_f64_with_fallback(eval, "ReqDex", "ReqDexString")?,
            req_int: keys.require_f64_with_fallback(eval, "ReqInt", "ReqIntString")?,
        })
    }
}

fn minion_optional_f64(
    keys: &OutputKeyRegistry,
    minion: &BTreeMap<String, OutputScalar>,
    key: &str,
) -> Result<Option<f64>> {
    let meta = keys
        .meta(key)
        .ok_or_else(|| anyhow::anyhow!("output key '{key}' is not recorded in output_keys.json"))?;
    if meta.value_type != "number" {
        bail!("output key '{key}' is not numeric (type={})", meta.value_type);
    }
    Ok(minion.get(key).and_then(OutputScalar::as_f64))
}

fn compute_support_score(
    metric: SupportRankMetric,
    full_dps: &MetricDelta,
    combined_dps: &MetricDelta,
    total_dps: &MetricDelta,
    total_dot_dps: &MetricDelta,
) -> f64 {
    let raw = match metric {
        SupportRankMetric::CombinedDps => combined_dps.delta,
        SupportRankMetric::FullDps => full_dps.delta,
        SupportRankMetric::TotalDps => total_dps.delta,
        SupportRankMetric::TotalDotDps => total_dot_dps.delta,
    };
    if raw.is_finite() { raw } else { f64::NEG_INFINITY }
}

fn load_all_supports_from_db(db: &IndexDb) -> Result<Vec<SupportCandidate>> {
    // Preload coverage rows for all `support` entities in one query.
    let mut coverage_by_id: BTreeMap<String, Vec<CoverageRow>> = BTreeMap::new();
    {
        let mut stmt = db.connection().prepare(
            "SELECT kind, id, scope, line, status FROM coverage \
             WHERE kind = 'support' AND scope = '' \
             ORDER BY rowid",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(CoverageRow {
                kind: r.get(0)?,
                id: r.get(1)?,
                scope: r.get(2)?,
                line: r.get(3)?,
                status: r.get(4)?,
            })
        })?;
        for row in rows {
            let cov = row?;
            coverage_by_id.entry(cov.id.clone()).or_default().push(cov);
        }
    }

    let mut stmt = db.connection().prepare(
        "SELECT id, name, json FROM entities WHERE kind = 'support' AND scope = '' ORDER BY id ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;

    let mut out: Vec<SupportCandidate> = Vec::new();
    for row in rows {
        let (gem_id, name, json_str) = row?;
        let val: JsonValue = serde_json::from_str(&json_str)
            .with_context(|| format!("invalid JSON payload for support '{gem_id}'"))?;
        let Some(obj) = val.as_object() else {
            continue;
        };

        let pob_id = obj
            .get("pob_id")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();
        let variant_id = obj
            .get("variant_id")
            .and_then(JsonValue::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let granted_effect_id = obj
            .get("granted_effect_id")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();

        let gem_families = extract_gem_families(obj.get("gem_family"));
        let tier = obj.get("tier").and_then(JsonValue::as_f64);
        let natural_max_level = obj
            .get("natural_max_level")
            .and_then(JsonValue::as_u64)
            .unwrap_or(1) as u32;
        let require_skill_types = extract_string_array(obj.get("require_skill_types"));
        let exclude_skill_types = extract_string_array(obj.get("exclude_skill_types"));
        let add_skill_types = extract_string_array(obj.get("add_skill_types"));
        let ignore_minion_types = obj
            .get("ignore_minion_types")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let support_gems_only = obj
            .get("support_gems_only")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let cannot_be_supported = obj
            .get("cannot_be_supported")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let is_trigger = obj
            .get("is_trigger")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let description = obj
            .get("description")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();

        let cov_rows = coverage_by_id
            .get(&gem_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (coverage_status, _counts) = summarize_coverage(cov_rows);
        let index_unsupported_lines: Vec<String> = cov_rows
            .iter()
            .filter(|c| c.status != "full")
            .map(|c| c.line.clone())
            .collect();

        let conditional_lines = collect_support_conditional_lines(obj, &description);
        let conditional_padding = !conditional_lines.is_empty();

        out.push(SupportCandidate {
            gem_id,
            pob_id,
            variant_id,
            granted_effect_id,
            name,
            gem_families,
            tier,
            natural_max_level,
            require_skill_types,
            exclude_skill_types,
            add_skill_types,
            ignore_minion_types,
            support_gems_only,
            cannot_be_supported,
            is_trigger,
            description,
            conditional_padding,
            conditional_lines,
            coverage_status,
            index_unsupported_lines,
        });
    }

    Ok(out)
}

fn extract_gem_families(val: Option<&JsonValue>) -> Vec<String> {
    match val {
        Some(JsonValue::String(s)) => s
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(ToString::to_string)
            .collect(),
        Some(JsonValue::Array(arr)) => arr
            .iter()
            .filter_map(JsonValue::as_str)
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(ToString::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn extract_string_array(val: Option<&JsonValue>) -> Vec<String> {
    val.and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(JsonValue::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn collect_support_conditional_lines(
    obj: &serde_json::Map<String, JsonValue>,
    description: &str,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut push_if_conditional = |raw: &str| {
        let clean = raw.replace('\n', " ").trim().to_string();
        if !clean.is_empty()
            && is_conditional_support_text(&clean)
            && !lines.iter().any(|existing| existing == &clean)
        {
            lines.push(clean);
        }
    };

    if !description.is_empty() {
        push_if_conditional(description);
    }

    if let Some(cov) = obj.get("coverage_lines").and_then(JsonValue::as_array) {
        for item in cov {
            if let Some(line) = item.get("line").and_then(JsonValue::as_str) {
                push_if_conditional(line);
            }
        }
    }

    if let Some(stat_sets) = obj.get("stat_sets").and_then(JsonValue::as_array) {
        for ss in stat_sets {
            if let Some(desc_lines) = ss.get("described_lines").and_then(JsonValue::as_array) {
                for line in desc_lines.iter().filter_map(JsonValue::as_str) {
                    push_if_conditional(line);
                }
            }
        }
    }

    lines
}

/// Detects conditional-padding clauses in support gem stat text / descriptions (mirroring
/// Pass 2's conditional review plus PoE 2 charge/ailment/enemy-state conditions).
pub fn is_conditional_support_text(line: &str) -> bool {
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
        "against ignited",
        "against chilled",
        "against frozen",
        "against shocked",
        "against bleeding",
        "against poisoned",
        "against blinded",
        "against stunned",
        "heavy stunned",
        "on hit",
        "on kill",
        "on critical",
        "while stationary",
        "while moving",
        "while surrounded",
        "in your presence",
        "after spending",
        "if your hits",
        "consume a",
        "consumes a",
        "if enemy",
        "if target",
        "if the target",
    ];
    PATTERNS.iter().any(|pat| lower.contains(pat))
}
