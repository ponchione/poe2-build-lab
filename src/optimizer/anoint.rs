use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, buildspec_to_xml, strip_prefix_ascii_ci, strip_suffix_ascii_ci};
use crate::copilot::MetricDelta;
use crate::db::{CoverageOverallStatus, IndexDb};
use crate::guardrails::{
    MilestonesFile, OutputKeyRegistry, apply_default_ranged_enemy_distance,
    primary_skill_group_for_ws,
};
use crate::pob::PobSupervisor;

use super::anoint_eval::{
    AnointEvalContext, AnointTierCRequest, evaluate_anoint_candidates, verify_anoint_tier_c,
};
use super::db_cache::load_anointable_notables_cached;
use super::helpers::resolve_milestone_name;

/// Ranking metric for amulet anoint proposals (§6.10 step 6).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum AnointMetric {
    /// Rank by `FullDPS` gain (falls back to `CombinedDPS` if no skills have `full_dps = true`).
    #[default]
    FullDps,
    /// Rank by `CombinedDPS` gain on the selected weapon set & primary socket group.
    CombinedDps,
    /// Rank by `TotalEHP` gain.
    TotalEhp,
    /// Balanced sum of relative DPS gain (%) and relative TotalEHP gain (%).
    Balanced,
}

/// Options controlling [`propose_anoints`].
#[derive(Debug, Clone)]
pub struct AnointOptions {
    /// Override milestone (`act1`..`act6`, `early-maps`, `endgame`).
    pub milestone: Option<String>,
    /// Weapon set (`1..=3`) to evaluate against (defaults to `spec.character.weapon_set`).
    pub weapon_set: Option<u8>,
    /// 1-based main socket group (defaults to primary combat group for the chosen weapon set).
    pub main_socket_group: Option<usize>,
    /// Ranking metric (default: `FullDps`).
    pub metric: AnointMetric,
    /// Maximum number of top recommendations returned (default: `15`).
    pub top_n: usize,
    /// Include notables whose `poe2.db` coverage has partial or unparsed stat lines.
    /// Defaults to `false` (§1 Principle 2: unmodelled/partial mechanics are not ranked by number).
    pub include_unverified_coverage: bool,
    /// Optional explicit subset of notable node IDs to evaluate (`None` = all unallocated
    /// recipe notables in `data/poe2.db`).
    pub candidate_node_ids: Option<Vec<u32>>,
    /// Number of Tier A overrides sent per worker `delta` RPC batch (default: `100`).
    pub chunk_size: usize,
    /// Re-verify the #1 recommendation via Tier C (`Allocates <Notable>` on the equipped Amulet)
    /// when an Amulet is equipped and the notable name is unique (default: `true`).
    pub verify_top_with_tier_c: bool,
    /// Reload the original base build into the worker after Tier C amulet verification (default
    /// `true`; pipeline callers that immediately load another build set this `false`).
    pub restore_base_after_tier_c: bool,
}

impl Default for AnointOptions {
    fn default() -> Self {
        Self {
            milestone: None,
            weapon_set: None,
            main_socket_group: None,
            metric: AnointMetric::FullDps,
            top_n: 15,
            include_unverified_coverage: false,
            candidate_node_ids: None,
            chunk_size: 256,
            verify_top_with_tier_c: true,
            restore_base_after_tier_c: true,
        }
    }
}

/// Anointable notable record loaded from `data/poe2.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnointCandidate {
    pub node_id: u32,
    pub ggg_id: String,
    pub name: String,
    pub is_blighted: bool,
    pub recipe: Vec<String>,
    pub stats: Vec<String>,
    pub coverage_status: CoverageOverallStatus,
    pub unparsed_lines: Vec<String>,
    pub partial_lines: Vec<String>,
}

/// A single ranked amulet anoint recommendation returned by [`propose_anoints`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnointRecommendation {
    pub rank: usize,
    pub node_id: u32,
    pub ggg_id: String,
    pub name: String,
    pub is_blighted: bool,
    pub currently_anointed: bool,
    pub recipe: Vec<String>,
    pub stats: Vec<String>,
    pub coverage_status: CoverageOverallStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unparsed_lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub partial_lines: Vec<String>,
    pub full_dps: MetricDelta,
    pub combined_dps: MetricDelta,
    pub total_ehp: MetricDelta,
    pub life: MetricDelta,
    pub energy_shield: MetricDelta,
    pub phys_max_hit: MetricDelta,
    pub str_delta: f64,
    pub dex_delta: f64,
    pub int_delta: f64,
    pub spirit_delta: f64,
    pub score: f64,
}

/// Tier C verification record for the #1 proposed anoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnointTierCVerification {
    pub node_id: u32,
    pub name: String,
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier_a_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier_c_full_dps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier_c_combined_dps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Complete report returned by [`propose_anoints`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnointReport {
    pub milestone: String,
    pub weapon_set: u8,
    pub main_socket_group: usize,
    pub metric: AnointMetric,
    pub total_recipe_notables_in_db: usize,
    pub evaluated_count: usize,
    pub skipped_allocated_count: usize,
    pub skipped_unverified_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub existing_anoint_node_ids: Vec<u32>,
    pub recommendations: Vec<AnointRecommendation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_tier_c_verification: Option<AnointTierCVerification>,
}

/// Loads every notable passive carrying a non-empty Distilled Emotion `recipe` from `data/poe2.db`,
/// along with its `coverage` status and unparsed/partial stat lines.
pub fn load_anointable_notables(db: &IndexDb) -> Result<Vec<AnointCandidate>> {
    Ok(load_anointable_notables_cached(db)?.as_ref().clone())
}

/// Ranks unallocated notables that carry a Distilled Emotion `recipe` in `data/poe2.db` via
/// Tier A `addNodes` (anointed node ID key) and returns top recommendations with emotion recipes
/// (§6.10 step 6).
pub fn propose_anoints(
    sup: &mut PobSupervisor,
    db: &IndexDb,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    spec: &BuildSpec,
    opts: &AnointOptions,
) -> Result<AnointReport> {
    let effective_milestone = resolve_milestone_name(
        opts.milestone.as_deref(),
        spec,
        &milestones.default_milestone,
    );
    let milestone_ctx = milestones.get(effective_milestone)?.to_milestone_context();
    let weapon_set = opts
        .weapon_set
        .unwrap_or_else(|| spec.character.weapon_set.clamp(1, 3));
    let main_socket_group = opts
        .main_socket_group
        .unwrap_or_else(|| primary_skill_group_for_ws(spec, weapon_set));

    let mut eval_spec = spec.clone();
    apply_default_ranged_enemy_distance(&mut eval_spec, db)?;
    let xml = buildspec_to_xml(&eval_spec, &milestone_ctx)
        .context("failed to render BuildSpec XML for anoint proposal")?;
    let load_res = sup
        .ensure_loaded_xml_fast(&xml)
        .context("failed to load BuildSpec into PoB2 worker for anoint proposal")?;

    let tree_allocated = crate::guardrails::types::collect_allocated_passives(spec, None);
    let all_anointables = load_anointable_notables_cached(db)?;
    let total_recipe_notables_in_db = all_anointables.len();
    let mut name_to_node_ids: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let mut anointable_ids: BTreeSet<u32> = BTreeSet::new();
    for cand in all_anointables.iter() {
        name_to_node_ids
            .entry(cand.name.to_lowercase())
            .or_default()
            .push(cand.node_id);
        anointable_ids.insert(cand.node_id);
    }

    let mut existing_anoint_set: BTreeSet<u32> = load_res
        .applied_state
        .kept_passives
        .iter()
        .filter(|p| {
            p.granted && anointable_ids.contains(&p.node_id) && !tree_allocated.contains(&p.node_id)
        })
        .map(|p| p.node_id)
        .collect();
    for item in spec.items.iter().filter(|it| {
        it.slot
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("Amulet"))
    }) {
        for line in item.raw.lines() {
            if let Some(parsed) = parse_anoint_line(line)
                && !parsed.disabled
                && parsed.matches_variant(item.variant)
                && let Some(ids) = name_to_node_ids.get(&parsed.notable_name.to_lowercase())
            {
                existing_anoint_set.extend(
                    ids.iter()
                        .copied()
                        .filter(|id| !tree_allocated.contains(id)),
                );
            }
        }
    }
    let existing_anoint_node_ids: Vec<u32> = existing_anoint_set.iter().copied().collect();

    let filter_ids: Option<BTreeSet<u32>> = opts
        .candidate_node_ids
        .as_ref()
        .map(|ids| ids.iter().copied().collect());
    let (mut candidates, mut skipped_allocated_count, mut skipped_unverified_count) =
        (Vec::new(), 0usize, 0usize);

    for cand in all_anointables.iter() {
        if filter_ids
            .as_ref()
            .is_some_and(|a| !a.contains(&cand.node_id))
        {
            continue;
        }
        if tree_allocated.contains(&cand.node_id) {
            skipped_allocated_count += 1;
            continue;
        }
        if !opts.include_unverified_coverage
            && !matches!(
                cand.coverage_status,
                CoverageOverallStatus::Full | CoverageOverallStatus::NoLines
            )
        {
            skipped_unverified_count += 1;
            continue;
        }
        candidates.push(cand.clone());
    }

    let has_full_dps_groups = spec.skills.iter().any(|g| g.enabled && g.full_dps);
    let use_full_dps = has_full_dps_groups
        && matches!(opts.metric, AnointMetric::FullDps | AnointMetric::Balanced);

    let evaluated_count = candidates.len();
    let eval_ctx = AnointEvalContext {
        existing_anoint_node_ids: &existing_anoint_node_ids,
        existing_anoint_set: &existing_anoint_set,
        weapon_set,
        main_socket_group,
        use_full_dps,
        has_full_dps_groups,
        opts,
    };
    let mut evaluated = evaluate_anoint_candidates(sup, keys, &candidates, &eval_ctx)?;

    evaluated.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.combined_dps.delta.total_cmp(&a.combined_dps.delta))
            .then_with(|| b.total_ehp.delta.total_cmp(&a.total_ehp.delta))
            .then_with(|| a.node_id.cmp(&b.node_id))
    });

    if opts.top_n > 0 && evaluated.len() > opts.top_n {
        evaluated.truncate(opts.top_n);
    }
    for (idx, rec) in evaluated.iter_mut().enumerate() {
        rec.rank = idx + 1;
    }

    let top_tier_c_verification = if opts.verify_top_with_tier_c
        && let Some(top) = evaluated.first()
    {
        let unique_name = name_to_node_ids
            .get(&top.name.to_lowercase())
            .is_some_and(|ids| ids.len() == 1);
        Some(verify_anoint_tier_c(
            sup,
            keys,
            &AnointTierCRequest {
                base_spec: &eval_spec,
                milestone_ctx: &milestone_ctx,
                weapon_set,
                main_socket_group,
                top,
                unique_name,
                restore_base_after: opts.restore_base_after_tier_c,
            },
        )?)
    } else {
        None
    };

    Ok(AnointReport {
        milestone: effective_milestone.to_string(),
        weapon_set,
        main_socket_group,
        metric: opts.metric,
        total_recipe_notables_in_db,
        evaluated_count,
        skipped_allocated_count,
        skipped_unverified_count,
        existing_anoint_node_ids,
        recommendations: evaluated,
        top_tier_c_verification,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedAnointLine {
    pub(crate) notable_name: String,
    pub(crate) disabled: bool,
    pub(crate) variants: Option<Vec<u32>>,
}

impl ParsedAnointLine {
    pub(crate) fn matches_variant(&self, selected: Option<u32>) -> bool {
        match (&self.variants, selected) {
            (Some(vs), Some(sel)) => vs.contains(&sel),
            _ => true,
        }
    }
}

/// UTF-8-safe parser for PoB2 and PoE 2 clipboard anoint lines (`Allocates <Notable>`), handling
/// optional leading `{enchant}` / `{crafted}` / `{implicit}` / `{tags:...}` / `{variant:...}` tags
/// and optional trailing `(enchant)` / `(implicit)` suffixes.
pub(crate) fn parse_anoint_line(line: &str) -> Option<ParsedAnointLine> {
    let mut s = line.trim();
    let (mut disabled, mut variants) = (false, None);
    while let Some(end) = s.strip_prefix('{').and_then(|r| r.find('}')) {
        let tag = &s[1..=end];
        if !tag.is_ascii() || tag.is_empty() {
            return None;
        }
        if tag.eq_ignore_ascii_case("disabled") {
            disabled = true;
        } else if let Some(rest) = strip_prefix_ascii_ci(tag, "variant:") {
            let vs: Vec<u32> = rest
                .split(',')
                .filter_map(|p| p.trim().parse().ok())
                .collect();
            if !vs.is_empty() {
                variants = Some(vs);
            }
        }
        s = s[end + 2..].trim_start();
    }
    let mut rest = strip_prefix_ascii_ci(s, "allocates ")?.trim();
    while let Some(stripped) = ["(enchant)", "(implicit)", "(crafted)"]
        .into_iter()
        .find_map(|sfx| strip_suffix_ascii_ci(rest.trim_end(), sfx))
    {
        rest = stripped.trim_end();
    }
    let rest = rest.trim_end();
    (!rest.is_empty()).then(|| ParsedAnointLine {
        notable_name: rest.to_string(),
        disabled,
        variants,
    })
}

/// Replaces any existing `Allocates ...` line on `raw` in-place with
/// `{enchant}Allocates <notable_name>` (stripping duplicate anoint lines and updating `Implicits: N`
/// cleanly), or inserts `{enchant}Allocates <notable_name>` into the enchant/implicit section.
pub fn apply_anoint_line_to_item_raw(raw: &str, notable_name: &str) -> String {
    let clean_name = notable_name.replace(['{', '}'], "").trim().to_string();
    let replacement_line = format!("{{enchant}}Allocates {clean_name}");
    let mut out_lines = Vec::new();
    let (mut out_imp_idx, mut imp_count, mut imp_seen, mut replaced) =
        (None, 0usize, 0usize, false);

    for line in raw.lines() {
        let trimmed = line.trim();
        if out_imp_idx.is_none()
            && let Some(count) = strip_prefix_ascii_ci(trimmed, "implicits:")
                .and_then(|r| r.trim().parse::<usize>().ok())
        {
            out_imp_idx = Some(out_lines.len());
            imp_count = count;
            out_lines.push(line.to_string());
            continue;
        }
        let counts_as_imp = out_imp_idx.is_some()
            && imp_seen < imp_count
            && !trimmed.is_empty()
            && trimmed != "--------"
            && strip_prefix_ascii_ci(trimmed, "requires class ").is_none();
        if counts_as_imp {
            imp_seen += 1;
        }
        if parse_anoint_line(line).is_some() {
            if !replaced {
                out_lines.push(replacement_line.clone());
                replaced = true;
            } else if counts_as_imp {
                imp_count = imp_count.saturating_sub(1);
                imp_seen = imp_seen.saturating_sub(1);
            }
        } else {
            out_lines.push(line.to_string());
        }
    }

    if !replaced {
        if let Some(i) = out_imp_idx {
            imp_count += 1;
            out_lines.insert(i + 1, replacement_line);
        } else {
            out_lines.push(replacement_line);
        }
    }
    if let Some(i) = out_imp_idx {
        out_lines[i] = format!("Implicits: {imp_count}");
    }
    format!("{}\n", out_lines.join("\n"))
}
