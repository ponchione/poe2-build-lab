use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, buildspec_to_xml};
use crate::copilot::MetricDelta;
use crate::db::{CoverageOverallStatus, CoverageRow, IndexDb, summarize_coverage};
use crate::guardrails::{MilestonesFile, OutputKeyRegistry, primary_skill_group_for_ws};
use crate::pob::PobSupervisor;

use super::anoint_eval::{evaluate_anoint_candidates, verify_anoint_tier_c};

/// Ranking metric for amulet anoint proposals (§6.10 step 6).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Override milestone (`act1`, `act3`, `act6`, `early-maps`, `endgame`).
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
            chunk_size: 100,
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

#[derive(Deserialize)]
struct LeanAnointNodeJson<'a> {
    #[serde(default, borrow)]
    id: Option<Cow<'a, str>>,
    #[serde(rename = "isNotable", default)]
    is_notable: Option<bool>,
    #[serde(rename = "isBlighted", default)]
    is_blighted: Option<bool>,
    #[serde(default, borrow)]
    recipe: Option<Vec<Option<Cow<'a, str>>>>,
    #[serde(default, borrow)]
    clean_stats: Option<Vec<Option<Cow<'a, str>>>>,
    #[serde(default, borrow)]
    stats: Option<Vec<Option<Cow<'a, str>>>>,
}

/// Loads every notable passive carrying a non-empty Distilled Emotion `recipe` from `data/poe2.db`,
/// along with its `coverage` status and unparsed/partial stat lines.
pub fn load_anointable_notables(db: &IndexDb) -> Result<Vec<AnointCandidate>> {
    let mut stmt = db.connection().prepare_cached(
        "SELECT id, name, json FROM entities \
         WHERE kind = 'passive' AND scope = '' AND json LIKE '%\"recipe\":[\"%' \
         ORDER BY CAST(id AS INTEGER) ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;

    struct RawAnointRow {
        id_str: String,
        node_id: u32,
        ggg_id: String,
        name: String,
        is_blighted: bool,
        recipe: Vec<String>,
        stats: Vec<String>,
    }

    let mut raw_rows: Vec<RawAnointRow> = Vec::with_capacity(1024);
    for row in rows {
        let (id_str, name, json_str) = row?;
        let Ok(node_id) = id_str.parse::<u32>() else {
            continue;
        };
        let parsed: LeanAnointNodeJson<'_> = serde_json::from_str(&json_str)
            .with_context(|| format!("invalid JSON payload for passive node {id_str}"))?;
        if !parsed.is_notable.unwrap_or(false) {
            continue;
        }
        let recipe: Vec<String> = parsed
            .recipe
            .map(|arr| {
                arr.into_iter()
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .map(Cow::into_owned)
                    .collect()
            })
            .unwrap_or_default();
        if recipe.is_empty() {
            continue;
        }
        let ggg_id = parsed
            .id
            .map(Cow::into_owned)
            .unwrap_or_else(|| id_str.clone());
        let is_blighted = parsed.is_blighted.unwrap_or(false);
        let stats: Vec<String> = parsed
            .clean_stats
            .or(parsed.stats)
            .map(|arr| arr.into_iter().flatten().map(Cow::into_owned).collect())
            .unwrap_or_default();
        raw_rows.push(RawAnointRow {
            id_str,
            node_id,
            ggg_id,
            name,
            is_blighted,
            recipe,
            stats,
        });
    }

    let mut coverage_by_id: BTreeMap<String, Vec<CoverageRow>> = BTreeMap::new();
    for id_chunk in raw_rows.chunks(500) {
        let placeholders = vec!["?"; id_chunk.len()].join(",");
        let sql = format!(
            "SELECT kind, id, scope, line, status FROM coverage \
             WHERE kind = 'passive' AND scope = '' AND id IN ({placeholders}) \
             ORDER BY rowid"
        );
        let mut cov_stmt = db.connection().prepare(&sql)?;
        let params: Vec<&dyn rusqlite::ToSql> = id_chunk
            .iter()
            .map(|r| &r.id_str as &dyn rusqlite::ToSql)
            .collect();
        let cov_rows = cov_stmt.query_map(params.as_slice(), |r| {
            Ok(CoverageRow {
                kind: r.get(0)?,
                id: r.get(1)?,
                scope: r.get(2)?,
                line: r.get(3)?,
                status: r.get(4)?,
            })
        })?;
        for cov in cov_rows {
            let cov = cov?;
            coverage_by_id.entry(cov.id.clone()).or_default().push(cov);
        }
    }

    let mut out: Vec<AnointCandidate> = Vec::with_capacity(raw_rows.len());
    for raw in raw_rows {
        let cov_rows = coverage_by_id
            .get(&raw.id_str)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (coverage_status, _counts) = summarize_coverage(cov_rows);
        let mut unparsed_lines = Vec::new();
        let mut partial_lines = Vec::new();
        for c in cov_rows {
            match c.status.as_str() {
                "none" => unparsed_lines.push(c.line.clone()),
                "partial" => partial_lines.push(c.line.clone()),
                _ => {}
            }
        }
        out.push(AnointCandidate {
            node_id: raw.node_id,
            ggg_id: raw.ggg_id,
            name: raw.name,
            is_blighted: raw.is_blighted,
            recipe: raw.recipe,
            stats: raw.stats,
            coverage_status,
            unparsed_lines,
            partial_lines,
        });
    }

    out.sort_by_key(|c| c.node_id);
    Ok(out)
}

/// Ranks unallocated notables that carry a Distilled Emotion `recipe` in `data/poe2.db` via
/// Tier A `addNodes` (anointed node ID key) and returns top recommendations with emotion recipes
/// (§6.10 step 6).
#[allow(clippy::too_many_arguments)]
pub fn propose_anoints(
    sup: &mut PobSupervisor,
    db: &IndexDb,
    keys: &OutputKeyRegistry,
    milestones: &MilestonesFile,
    spec: &BuildSpec,
    opts: &AnointOptions,
) -> Result<AnointReport> {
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

    let weapon_set = opts
        .weapon_set
        .unwrap_or_else(|| spec.character.weapon_set.clamp(1, 3));
    let main_socket_group = opts
        .main_socket_group
        .unwrap_or_else(|| primary_skill_group_for_ws(spec, weapon_set));

    let xml = buildspec_to_xml(spec, &milestone_ctx)
        .context("failed to render BuildSpec XML for anoint proposal")?;
    let load_res = sup
        .ensure_loaded_xml(&xml)
        .context("failed to load BuildSpec into PoB2 worker for anoint proposal")?;

    // Nodes allocated directly on the passive tree (never proposed as an anoint).
    let mut tree_allocated: BTreeSet<u32> = BTreeSet::new();
    tree_allocated.extend(spec.tree.nodes.iter().copied());
    tree_allocated.extend(spec.tree.weapon_set_1.iter().copied());
    tree_allocated.extend(spec.tree.weapon_set_2.iter().copied());
    tree_allocated.extend(spec.tree.weapon_set_3.iter().copied());

    // Load all recipe-bearing notables from `data/poe2.db` and count name multiplicity for Tier C.
    let all_anointables = load_anointable_notables(db)?;
    let total_recipe_notables_in_db = all_anointables.len();
    let mut name_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut name_to_node_ids: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for cand in &all_anointables {
        let lower = cand.name.to_lowercase();
        *name_counts.entry(lower.clone()).or_insert(0) += 1;
        name_to_node_ids
            .entry(lower)
            .or_default()
            .push(cand.node_id);
    }

    // Any notable currently granted by an equipped item (e.g. existing amulet `Allocates X`,
    // `{enchant}Allocates X`, or clipboard `Allocates X (enchant)`).
    // Note: PoB2's `PassiveSpec:CollectGrantedPassiveNodesFromItems` only adds granted Sockets to
    // `spec.allocNodes` (`kept_passives`), whereas granted Notables are applied directly inside
    // `CalcSetup.lua:1825`, so we inspect both `kept_passives` and equipped item `Allocates` lines.
    let mut existing_anoint_set: BTreeSet<u32> = load_res
        .applied_state
        .kept_passives
        .iter()
        .filter(|p| p.granted && !tree_allocated.contains(&p.node_id))
        .map(|p| p.node_id)
        .collect();
    for item in &spec.items {
        if item.slot.as_deref().is_none_or(str::is_empty) {
            continue;
        }
        for line in item.raw.lines() {
            if let Some(parsed) = parse_anoint_line(line)
                && !parsed.disabled
            {
                let target_name = parsed.notable_name.to_lowercase();
                if let Some(ids) = name_to_node_ids.get(&target_name) {
                    for &nid in ids {
                        if !tree_allocated.contains(&nid) {
                            existing_anoint_set.insert(nid);
                        }
                    }
                }
            }
        }
    }
    let existing_anoint_node_ids: Vec<u32> = existing_anoint_set.iter().copied().collect();

    let filter_ids: Option<BTreeSet<u32>> = opts
        .candidate_node_ids
        .as_ref()
        .map(|ids| ids.iter().copied().collect());

    let mut candidates: Vec<AnointCandidate> = Vec::new();
    let mut skipped_allocated_count = 0usize;
    let mut skipped_unverified_count = 0usize;

    for cand in all_anointables {
        if let Some(ref allowed) = filter_ids
            && !allowed.contains(&cand.node_id)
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
        candidates.push(cand);
    }

    let has_full_dps_groups = spec.skills.iter().any(|g| g.enabled && g.full_dps);
    let use_full_dps = has_full_dps_groups
        && matches!(opts.metric, AnointMetric::FullDps | AnointMetric::Balanced);

    let evaluated_count = candidates.len();
    let mut evaluated = evaluate_anoint_candidates(
        sup,
        keys,
        &candidates,
        &existing_anoint_node_ids,
        &existing_anoint_set,
        weapon_set,
        main_socket_group,
        use_full_dps,
        has_full_dps_groups,
        opts,
    )?;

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

    let top_tier_c_verification = if opts.verify_top_with_tier_c {
        if let Some(top) = evaluated.first() {
            let unique_name = name_counts
                .get(&top.name.to_lowercase())
                .copied()
                .unwrap_or(0)
                == 1;
            Some(verify_anoint_tier_c(
                sup,
                keys,
                spec,
                &milestone_ctx,
                weapon_set,
                main_socket_group,
                top,
                unique_name,
                opts.restore_base_after_tier_c,
            )?)
        } else {
            None
        }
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
}

/// UTF-8-safe parser for PoB2 and PoE 2 clipboard anoint lines (`Allocates <Notable>`), handling
/// optional leading `{enchant}` / `{crafted}` / `{implicit}` / `{tags:...}` tags and optional
/// trailing `(enchant)` / `(implicit)` suffixes.
pub(crate) fn parse_anoint_line(line: &str) -> Option<ParsedAnointLine> {
    let mut s = line.trim();
    let mut disabled = false;
    while s.starts_with('{') {
        let end = s.find('}')?;
        let tag = &s[1..end];
        if !tag.is_ascii() || tag.is_empty() {
            return None;
        }
        if tag.eq_ignore_ascii_case("disabled") {
            disabled = true;
        }
        s = s[end + 1..].trim_start();
    }

    const PREFIX: &str = "allocates ";
    let prefix_slice = s.get(..PREFIX.len())?;
    if !prefix_slice.eq_ignore_ascii_case(PREFIX) {
        return None;
    }

    let mut rest = s[PREFIX.len()..].trim();
    loop {
        let trimmed = rest.trim_end();
        if let Some((paren_idx, _)) = trimmed.char_indices().rev().find(|&(_, ch)| ch == '(') {
            let suffix = &trimmed[paren_idx..];
            if suffix.eq_ignore_ascii_case("(enchant)")
                || suffix.eq_ignore_ascii_case("(implicit)")
                || suffix.eq_ignore_ascii_case("(crafted)")
            {
                rest = trimmed[..paren_idx].trim_end();
                continue;
            }
        }
        rest = trimmed;
        break;
    }

    if rest.is_empty() {
        return None;
    }

    Some(ParsedAnointLine {
        notable_name: rest.to_string(),
        disabled,
    })
}

fn parse_implicits_header(line: &str) -> Option<usize> {
    let trimmed = line.trim();
    const HEADER: &str = "implicits:";
    let prefix = trimmed.get(..HEADER.len())?;
    if !prefix.eq_ignore_ascii_case(HEADER) {
        return None;
    }
    trimmed[HEADER.len()..].trim().parse::<usize>().ok()
}

/// Replaces any existing `Allocates ...` line on `raw` in-place with
/// `{enchant}Allocates <notable_name>` (stripping duplicate anoint lines and updating `Implicits: N`
/// cleanly), or inserts `{enchant}Allocates <notable_name>` into the enchant/implicit section.
pub fn apply_anoint_line_to_item_raw(raw: &str, notable_name: &str) -> String {
    let clean_name = notable_name.replace(['{', '}'], "").trim().to_string();
    let replacement_line = format!("{{enchant}}Allocates {clean_name}");
    let raw_lines: Vec<String> = raw.lines().map(ToString::to_string).collect();

    let mut implicits_idx: Option<usize> = None;
    let mut implicits_count: usize = 0;
    for (idx, line) in raw_lines.iter().enumerate() {
        if let Some(count) = parse_implicits_header(line) {
            implicits_idx = Some(idx);
            implicits_count = count;
            break;
        }
    }

    // Track lines inside the `Implicits: N` header block (`Item.lua:1369-1379`) so removing
    // extra duplicate anoint lines updates `Implicits: N` without shifting explicits into implicits.
    let mut in_implicits_block = vec![false; raw_lines.len()];
    if let Some(imp_idx) = implicits_idx {
        let mut seen = 0usize;
        for (idx, line) in raw_lines.iter().enumerate().skip(imp_idx + 1) {
            let trimmed = line.trim();
            if trimmed.is_empty()
                || trimmed == "--------"
                || trimmed
                    .get(..15)
                    .is_some_and(|p| p.eq_ignore_ascii_case("requires class "))
            {
                continue;
            }
            if seen < implicits_count {
                in_implicits_block[idx] = true;
                seen += 1;
            } else {
                break;
            }
        }
    }

    let mut out_lines: Vec<String> = Vec::with_capacity(raw_lines.len() + 1);
    let mut out_implicits_idx: Option<usize> = None;
    let mut replaced = false;

    for (idx, line) in raw_lines.into_iter().enumerate() {
        if Some(idx) == implicits_idx {
            out_implicits_idx = Some(out_lines.len());
            out_lines.push(line);
            continue;
        }
        if parse_anoint_line(&line).is_some() {
            if !replaced {
                out_lines.push(replacement_line.clone());
                replaced = true;
            } else if in_implicits_block[idx] {
                implicits_count = implicits_count.saturating_sub(1);
            }
            continue;
        }
        out_lines.push(line);
    }

    if !replaced {
        if let Some(imp_out_idx) = out_implicits_idx {
            implicits_count += 1;
            out_lines.insert(imp_out_idx + 1, replacement_line);
        } else {
            out_lines.push(replacement_line);
        }
    }

    if let Some(imp_out_idx) = out_implicits_idx {
        out_lines[imp_out_idx] = format!("Implicits: {implicits_count}");
    }

    let mut joined = out_lines.join("\n");
    joined.push('\n');
    joined
}
