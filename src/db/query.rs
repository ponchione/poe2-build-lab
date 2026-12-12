use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};
use rusqlite::{OptionalExtension, params, params_from_iter};
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::db::{CoverageRow, CoverageStatusCounts, EntityRow, IndexDb, VALID_ENTITY_KINDS};
use crate::ingest::{clean_skilltree_stat_text, extract_overlay_unique_lines_from_raw};

/// Aggregate PoB2 model-coverage classification for an entity or variant.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CoverageOverallStatus {
    /// Every recorded stat line parsed fully (`full > 0 && partial == 0 && none == 0`).
    Full,
    /// Mix of parsed/partial/unparsed lines, or at least one partially parsed line.
    Partial,
    /// Zero lines parsed (`none > 0 && full == 0 && partial == 0`).
    None,
    /// Entity has no recorded stat lines in the `coverage` table.
    NoLines,
}

impl CoverageOverallStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Partial => "partial",
            Self::None => "none",
            Self::NoLines => "no_lines",
        }
    }
}

/// Single line of PoB2 parse coverage recorded in `data/poe2.db`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoverageLine {
    pub line: String,
    pub status: String,
}

impl From<CoverageRow> for CoverageLine {
    fn from(row: CoverageRow) -> Self {
        Self {
            line: row.line,
            status: row.status,
        }
    }
}

/// Computes overall coverage status and per-status counts from coverage rows.
pub fn summarize_coverage(rows: &[CoverageRow]) -> (CoverageOverallStatus, CoverageStatusCounts) {
    let mut counts = CoverageStatusCounts::default();
    for row in rows {
        match row.status.as_str() {
            "full" => counts.full += 1,
            "partial" => counts.partial += 1,
            "none" => counts.none += 1,
            _ => {}
        }
    }
    let status = if counts.total() == 0 {
        CoverageOverallStatus::NoLines
    } else if counts.partial == 0 && counts.none == 0 {
        CoverageOverallStatus::Full
    } else if counts.full == 0 && counts.partial == 0 {
        CoverageOverallStatus::None
    } else {
        CoverageOverallStatus::Partial
    };
    (status, counts)
}

// ---------------------------------------------------------------------------
// FTS5 entity query types (`poe2lab query`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryOptions {
    pub kind: Option<String>,
    pub scope: Option<String>,
    pub limit: usize,
}

impl Default for QueryOptions {
    fn default() -> Self {
        Self {
            kind: None,
            scope: None,
            limit: 20,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResponse {
    pub query: String,
    pub fts_expr: String,
    pub kind: Option<String>,
    pub scope: Option<String>,
    pub limit: usize,
    pub total_returned: usize,
    pub hits: Vec<QueryHit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryHit {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub scope: String,
    pub score: f64,
    pub tags: Vec<String>,
    pub stats: Vec<String>,
    pub coverage_status: CoverageOverallStatus,
    pub coverage_counts: CoverageStatusCounts,
    pub coverage_lines: Vec<CoverageLine>,
    pub metadata: JsonValue,
}

// ---------------------------------------------------------------------------
// Passive node inspection types (`poe2lab node`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedClassScope {
    pub requested: String,
    pub class_name: String,
    pub ascendancy_id: Option<String>,
    pub ascendancy_name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeFlags {
    pub is_notable: bool,
    pub is_keystone: bool,
    pub is_jewel_socket: bool,
    pub is_mastery: bool,
    pub is_generic_attribute: bool,
    pub is_blighted: bool,
    pub is_free: bool,
    pub is_multiple_choice: bool,
    pub is_multiple_choice_option: bool,
    pub is_multiple_choice_variant: bool,
    pub is_class_start: bool,
    pub is_ascendancy_start: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeCoverageFlags {
    pub unknown: bool,
    pub extra: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverrideBaseInfo {
    pub base_name: String,
    pub base_stats: Vec<String>,
    pub override_skill: Option<u32>,
    pub scope_kind: Option<String>,
    pub scope_class: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeOverrideSummary {
    pub scope: String,
    pub scope_kind: Option<String>,
    pub name: String,
    pub stats: Vec<String>,
    pub override_skill: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeNeighbor {
    pub node_id: u32,
    pub name: String,
    pub passive_kind: String,
    pub scope: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnlockRequirementNode {
    pub id: u32,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnlockConstraintInfo {
    pub ascendancy: Option<String>,
    pub required_nodes: Vec<UnlockRequirementNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeVariantInfo {
    pub effect_id: u32,
    pub granted_skill_name: Option<String>,
    pub stats: Vec<String>,
    pub coverage_status: CoverageOverallStatus,
    pub coverage_counts: CoverageStatusCounts,
    pub coverage_lines: Vec<CoverageLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeMatchRef {
    pub node_id: u32,
    pub name: String,
    pub scope: String,
    pub passive_kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeInspection {
    pub node_id: u32,
    pub ggg_id: String,
    pub name: String,
    pub passive_kind: String,
    pub requested_class: Option<String>,
    pub resolved_class: Option<ResolvedClassScope>,
    pub resolved_scope: String,
    pub override_applied: bool,
    pub base_node: Option<OverrideBaseInfo>,
    pub available_overrides: Vec<NodeOverrideSummary>,
    pub ascendancy_id: Option<String>,
    pub ascendancy_name: Option<String>,
    pub ascendancy_class: Option<String>,
    pub flags: NodeFlags,
    pub stats: Vec<String>,
    pub raw_stats: Vec<String>,
    pub granted_passive_points: Option<i64>,
    pub passive_points_granted: Option<i64>,
    pub weapon_passive_points_granted: Option<i64>,
    pub multiple_choice_parent: Option<u32>,
    pub neighbors: Vec<NodeNeighbor>,
    pub unlock_constraint: Option<UnlockConstraintInfo>,
    pub anoint_recipe: Vec<String>,
    pub variants: Vec<NodeVariantInfo>,
    pub coverage_status: CoverageOverallStatus,
    pub coverage_flags: NodeCoverageFlags,
    pub coverage_counts: CoverageStatusCounts,
    pub coverage_lines: Vec<CoverageLine>,
    pub other_matches: Vec<NodeMatchRef>,
}

// ---------------------------------------------------------------------------
// FTS5 query sanitizer & validator
// ---------------------------------------------------------------------------

/// Validates and normalizes an optional `--kind` filter against [`VALID_ENTITY_KINDS`].
pub fn normalize_entity_kind(kind: &str) -> Result<String> {
    let lower = kind.trim().to_ascii_lowercase();
    if VALID_ENTITY_KINDS.contains(&lower.as_str()) {
        Ok(lower)
    } else {
        bail!(
            "unknown entity kind '{}'; valid kinds: {}",
            kind,
            VALID_ENTITY_KINDS.join(", ")
        );
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FtsToken {
    Term(String),
    Op(&'static str),
}

/// Converts free-form user search text into a safe SQLite FTS5 `MATCH` expression.
///
/// - Preserves double-quoted phrases (`"additional Weapon Set"`).
/// - Supports prefix wildcards (`infiltrat*` -> `"infiltrat"*`).
/// - Supports explicit uppercase `OR` and `AND` operators between valid terms.
/// - Wraps all bare terms in double quotes so punctuation such as `:`, `-`, `+`, `'`, `%`, `/`
///   never triggers FTS5 syntax errors or accidental column/NOT operators.
pub fn build_fts5_match_expr(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("query text must not be empty");
    }

    let mut raw_tokens: Vec<FtsToken> = Vec::new();
    let chars: Vec<char> = trimmed.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }

        if chars[i] == '"' {
            i += 1;
            let start = i;
            while i < chars.len() && chars[i] != '"' {
                i += 1;
            }
            let phrase: String = chars[start..i].iter().collect();
            if i < chars.len() && chars[i] == '"' {
                i += 1;
            }
            let cleaned = phrase.replace('"', "");
            if cleaned.chars().any(char::is_alphanumeric) {
                raw_tokens.push(FtsToken::Term(format!("\"{cleaned}\"")));
            }
            continue;
        }

        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() && chars[i] != '"' {
            i += 1;
        }
        let word: String = chars[start..i].iter().collect();
        if word == "OR" {
            raw_tokens.push(FtsToken::Op("OR"));
            continue;
        }
        if word == "AND" {
            raw_tokens.push(FtsToken::Op("AND"));
            continue;
        }

        let is_prefix = word.ends_with('*');
        let body = if is_prefix {
            word.trim_end_matches('*')
        } else {
            word.as_str()
        };
        let cleaned = body.replace('"', "");
        if cleaned.chars().any(char::is_alphanumeric) {
            if is_prefix {
                raw_tokens.push(FtsToken::Term(format!("\"{cleaned}\"*")));
            } else {
                raw_tokens.push(FtsToken::Term(format!("\"{cleaned}\"")));
            }
        }
    }

    // Filter out leading, trailing, or consecutive boolean operators.
    let mut out: Vec<String> = Vec::new();
    let mut pending_op: Option<&'static str> = None;
    for tok in raw_tokens {
        match tok {
            FtsToken::Op(op) => {
                if !out.is_empty() {
                    pending_op = Some(op);
                }
            }
            FtsToken::Term(term) => {
                if let Some(op) = pending_op.take() {
                    out.push(op.to_string());
                }
                out.push(term);
            }
        }
    }

    if out.is_empty() {
        bail!("query '{}' contains no searchable alphanumeric terms", raw);
    }

    Ok(out.join(" "))
}

// ---------------------------------------------------------------------------
// IndexDb query & node lookup methods
// ---------------------------------------------------------------------------

impl IndexDb {
    /// Performs a ranked FTS5 lookup over `search_fts` + `entities` + `coverage` (§6.9).
    ///
    /// Exact `entities.id` matches (subject to `--kind` and `--scope`) are surfaced first,
    /// followed by BM25-ranked FTS5 matches (weighting `name` > `tags` > `body`, with exact
    /// case-insensitive name boost and deterministic tie-breaking).
    pub fn query(&self, text: &str, opts: &QueryOptions) -> Result<QueryResponse> {
        let query_trimmed = text.trim();
        let fts_expr = build_fts5_match_expr(query_trimmed)?;
        let kind = match opts.kind.as_deref() {
            Some(k) if !k.trim().is_empty() => Some(normalize_entity_kind(k)?),
            _ => None,
        };
        let scope = opts.scope.as_deref().map(|s| s.trim().to_string());

        if opts.limit == 0 {
            return Ok(QueryResponse {
                query: query_trimmed.to_string(),
                fts_expr,
                kind,
                scope,
                limit: 0,
                total_returned: 0,
                hits: Vec::new(),
            });
        }

        let mut hits: Vec<QueryHit> = Vec::new();
        let mut seen: BTreeSet<(String, String, String)> = BTreeSet::new();

        // 1. Exact ID lookup (handles queries like `50042` or `Metadata/Items/Gem/SkillGemFireball`).
        {
            let mut sql = String::from(
                "SELECT kind, id, name, scope, json FROM entities WHERE id = ?1",
            );
            let mut bind: Vec<rusqlite::types::Value> =
                vec![rusqlite::types::Value::Text(query_trimmed.to_string())];
            if let Some(ref k) = kind {
                sql.push_str(&format!(" AND kind = ?{}", bind.len() + 1));
                bind.push(rusqlite::types::Value::Text(k.clone()));
            }
            if let Some(ref sc) = scope {
                sql.push_str(&format!(" AND LOWER(scope) = LOWER(?{})", bind.len() + 1));
                bind.push(rusqlite::types::Value::Text(sc.clone()));
            }
            sql.push_str(&format!(
                " ORDER BY CASE WHEN scope = '' THEN 0 ELSE 1 END ASC, kind ASC, scope ASC LIMIT ?{}",
                bind.len() + 1
            ));
            bind.push(rusqlite::types::Value::Integer(opts.limit as i64));

            let mut stmt = self.connection().prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(bind), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?;

            for row in rows {
                let (ekind, eid, ename, escope, json_str) = row?;
                let key = (ekind.clone(), eid.clone(), escope.clone());
                if seen.insert(key) {
                    let json_val: JsonValue = serde_json::from_str(&json_str).with_context(|| {
                        format!("invalid JSON payload for {ekind}:{eid}:{escope}")
                    })?;
                    hits.push(self.build_query_hit(
                        ekind,
                        eid,
                        ename,
                        escope,
                        1000.0,
                        &json_val,
                    )?);
                }
            }
        }

        // 2. Ranked FTS5 lookup.
        if hits.len() < opts.limit {
            let remaining = opts.limit - hits.len();
            // Request a slightly larger window when exact-ID hits were prepended so dedup does
            // not under-fill `opts.limit`.
            let fetch_limit = remaining.saturating_add(hits.len());

            let mut sql = String::from(
                "SELECT e.kind, e.id, e.name, e.scope, e.json, \
                        -bm25(search_fts, 0.0, 0.0, 0.0, 10.0, 3.0, 1.0) AS score \
                 FROM search_fts \
                 JOIN entities AS e \
                   ON e.kind = search_fts.kind \
                  AND e.id = search_fts.id \
                  AND e.scope = search_fts.scope \
                 WHERE search_fts MATCH ?1",
            );
            let mut bind: Vec<rusqlite::types::Value> =
                vec![rusqlite::types::Value::Text(fts_expr.clone())];
            if let Some(ref k) = kind {
                sql.push_str(&format!(" AND search_fts.kind = ?{}", bind.len() + 1));
                bind.push(rusqlite::types::Value::Text(k.clone()));
            }
            if let Some(ref sc) = scope {
                sql.push_str(&format!(
                    " AND LOWER(search_fts.scope) = LOWER(?{})",
                    bind.len() + 1
                ));
                bind.push(rusqlite::types::Value::Text(sc.clone()));
            }
            let exact_name_idx = bind.len() + 1;
            bind.push(rusqlite::types::Value::Text(query_trimmed.to_string()));
            let limit_idx = bind.len() + 1;
            bind.push(rusqlite::types::Value::Integer(fetch_limit as i64));

            sql.push_str(&format!(
                " ORDER BY \
                    CASE WHEN LOWER(e.name) = LOWER(?{exact_name_idx}) THEN 0 ELSE 1 END ASC, \
                    bm25(search_fts, 0.0, 0.0, 0.0, 10.0, 3.0, 1.0) ASC, \
                    CASE WHEN e.scope = '' THEN 0 ELSE 1 END ASC, \
                    e.kind ASC, \
                    e.id ASC, \
                    e.scope ASC \
                  LIMIT ?{limit_idx}"
            ));

            let mut stmt = self.connection().prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(bind), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, f64>(5)?,
                ))
            })?;

            for row in rows {
                if hits.len() >= opts.limit {
                    break;
                }
                let (ekind, eid, ename, escope, json_str, score) = row?;
                let key = (ekind.clone(), eid.clone(), escope.clone());
                if seen.insert(key) {
                    let json_val: JsonValue = serde_json::from_str(&json_str).with_context(|| {
                        format!("invalid JSON payload for {ekind}:{eid}:{escope}")
                    })?;
                    hits.push(self.build_query_hit(ekind, eid, ename, escope, score, &json_val)?);
                }
            }
        }

        let total_returned = hits.len();
        Ok(QueryResponse {
            query: query_trimmed.to_string(),
            fts_expr,
            kind,
            scope,
            limit: opts.limit,
            total_returned,
            hits,
        })
    }

    fn build_query_hit(
        &self,
        kind: String,
        id: String,
        name: String,
        scope: String,
        score: f64,
        json_val: &JsonValue,
    ) -> Result<QueryHit> {
        let cov_rows = self.entity_coverage(&kind, &id, &scope)?;
        let (coverage_status, coverage_counts) = summarize_coverage(&cov_rows);
        let coverage_lines = cov_rows.into_iter().map(CoverageLine::from).collect();
        let tags = extract_entity_tags(&kind, &scope, json_val);
        let stats = extract_entity_stats(&kind, json_val);
        let metadata = build_entity_metadata(&kind, json_val);

        Ok(QueryHit {
            kind,
            id,
            name,
            scope,
            score: round_score(score),
            tags,
            stats,
            coverage_status,
            coverage_counts,
            coverage_lines,
            metadata,
        })
    }

    /// Resolves a class name (e.g. `"Shadow"`, `"Duelist"`), ascendancy ID (e.g. `"Witch3b"`,
    /// `"Shadow2"`), or ascendancy display name (e.g. `"Abyssal Lich"`, `"Master at Arms"`)
    /// against the `ascendancy` rows in `data/poe2.db`.
    pub fn resolve_class_scope(&self, input: &str) -> Result<ResolvedClassScope> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            bail!("--class value must not be empty");
        }

        let mut stmt = self.connection().prepare(
            "SELECT id, name, scope FROM entities WHERE kind = 'ascendancy' ORDER BY scope, id",
        )?;
        let asc_rows: Vec<(String, String, String)> = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut classes: BTreeSet<String> = BTreeSet::new();
        for (_, _, cls) in &asc_rows {
            classes.insert(cls.clone());
        }

        // 1. Match playable class name (case-insensitive).
        if let Some(canonical_class) = classes
            .iter()
            .find(|c| c.eq_ignore_ascii_case(trimmed))
            .cloned()
        {
            return Ok(ResolvedClassScope {
                requested: trimmed.to_string(),
                class_name: canonical_class,
                ascendancy_id: None,
                ascendancy_name: None,
            });
        }

        // 2. Match ascendancy internal ID or display name (case-insensitive).
        if let Some((asc_id, asc_name, cls)) = asc_rows
            .iter()
            .find(|(id, name, _)| {
                id.eq_ignore_ascii_case(trimmed) || name.eq_ignore_ascii_case(trimmed)
            })
            .cloned()
        {
            return Ok(ResolvedClassScope {
                requested: trimmed.to_string(),
                class_name: cls,
                ascendancy_id: Some(asc_id),
                ascendancy_name: Some(asc_name),
            });
        }

        let valid_classes: Vec<&str> = classes.iter().map(String::as_str).collect();
        bail!(
            "unknown class or ascendancy '{}'; playable classes: {} (ascendancy IDs/names such as Shadow2, Duelist1, Witch3b, or 'Abyssal Lich' are also accepted)",
            trimmed,
            valid_classes.join(", ")
        );
    }

    /// Inspects a passive node by numeric GGG skill ID or name, applying class/ascendancy
    /// `overridePairs` when `--class` is supplied, and returning neighbors from `passive_edges`,
    /// `unlockConstraint`, `anoint` recipe, variant options, and coverage lines (§6.9).
    pub fn inspect_node(&self, id_or_name: &str, class: Option<&str>) -> Result<NodeInspection> {
        let trimmed = id_or_name.trim();
        if trimmed.is_empty() {
            bail!("node id or name must not be empty");
        }

        let resolved_class = match class {
            Some(c) if !c.trim().is_empty() => Some(self.resolve_class_scope(c)?),
            _ => None,
        };

        let (node_id, effective_row, base_row, other_matches) =
            if let Ok(parsed_id) = trimmed.parse::<u32>() {
                let id_str = parsed_id.to_string();
                let base = self
                    .get_entity("passive", &id_str, "")?
                    .ok_or_else(|| anyhow::anyhow!("passive node {parsed_id} not found"))?;
                let effective = self.resolve_effective_passive(
                    &id_str,
                    &base,
                    resolved_class.as_ref(),
                )?;
                (parsed_id, effective, base, Vec::new())
            } else {
                self.resolve_passive_by_name(trimmed, resolved_class.as_ref())?
            };

        let id_str = node_id.to_string();
        let eff_obj = effective_row
            .json
            .as_object()
            .with_context(|| format!("passive node {node_id} payload is not a JSON object"))?;
        let base_obj = base_row
            .json
            .as_object()
            .with_context(|| format!("base passive node {node_id} payload is not a JSON object"))?;

        let override_applied = !effective_row.scope.is_empty();
        let base_node = if override_applied {
            Some(OverrideBaseInfo {
                base_name: base_row.name.clone(),
                base_stats: extract_passive_clean_stats(base_obj),
                override_skill: json_u32(eff_obj, "override_skill"),
                scope_kind: json_str(eff_obj, "scope_kind").map(ToString::to_string),
                scope_class: json_str(eff_obj, "scope_class").map(ToString::to_string),
            })
        } else {
            None
        };

        // List all available class/ascendancy overrides for this node ID.
        let available_overrides = self.list_passive_overrides(&id_str)?;

        // Neighbors from cleaned undirected `passive_edges`, resolved in the same class view.
        let neighbor_ids = self.passive_neighbors(node_id)?;
        let mut neighbors = Vec::with_capacity(neighbor_ids.len());
        for nbr_id in neighbor_ids {
            let nbr_str = nbr_id.to_string();
            if let Some(nbr_base) = self.get_entity("passive", &nbr_str, "")? {
                let nbr_eff = self.resolve_effective_passive(
                    &nbr_str,
                    &nbr_base,
                    resolved_class.as_ref(),
                )?;
                let nbr_kind = nbr_eff
                    .json
                    .as_object()
                    .map(|o| classify_passive_kind(o).to_string())
                    .unwrap_or_else(|| "small".to_string());
                neighbors.push(NodeNeighbor {
                    node_id: nbr_id,
                    name: nbr_eff.name,
                    passive_kind: nbr_kind,
                    scope: nbr_eff.scope,
                });
            } else {
                neighbors.push(NodeNeighbor {
                    node_id: nbr_id,
                    name: String::new(),
                    passive_kind: "unknown".to_string(),
                    scope: String::new(),
                });
            }
        }

        // `unlockConstraint`
        let unlock_constraint = self.extract_unlock_constraint(eff_obj)?;

        // `anoint` recipe
        let anoint_recipe = eff_obj
            .get("recipe")
            .and_then(JsonValue::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(JsonValue::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();

        // Variant effects + per-variant coverage rows (`scope = "variant:<effectId>"`)
        let variants = self.extract_variants(&id_str, eff_obj)?;

        // Coverage rows for `(passive, id, resolved_scope)`
        let cov_rows = self.entity_coverage("passive", &id_str, &effective_row.scope)?;
        let (coverage_status, coverage_counts) = summarize_coverage(&cov_rows);
        let coverage_lines: Vec<CoverageLine> =
            cov_rows.into_iter().map(CoverageLine::from).collect();

        let coverage_flags = eff_obj
            .get("coverage_summary")
            .and_then(JsonValue::as_object)
            .map(|cs| NodeCoverageFlags {
                unknown: cs.get("unknown").and_then(JsonValue::as_bool).unwrap_or(false),
                extra: cs.get("extra").and_then(JsonValue::as_bool).unwrap_or(false),
            })
            .unwrap_or(NodeCoverageFlags {
                unknown: coverage_counts.none > 0,
                extra: coverage_counts.partial > 0,
            });

        let flags = extract_node_flags(eff_obj);
        let passive_kind = classify_passive_kind(eff_obj).to_string();
        let stats = extract_passive_clean_stats(eff_obj);
        let raw_stats = eff_obj
            .get("stats")
            .and_then(JsonValue::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(JsonValue::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let ggg_id = json_str(eff_obj, "id")
            .or_else(|| json_str(base_obj, "id"))
            .unwrap_or(&id_str)
            .to_string();

        Ok(NodeInspection {
            node_id,
            ggg_id,
            name: effective_row.name,
            passive_kind,
            requested_class: resolved_class.as_ref().map(|c| c.requested.clone()),
            resolved_class,
            resolved_scope: effective_row.scope,
            override_applied,
            base_node,
            available_overrides,
            ascendancy_id: json_str(eff_obj, "ascendancyId").map(ToString::to_string),
            ascendancy_name: json_str(eff_obj, "ascendancy_name").map(ToString::to_string),
            ascendancy_class: json_str(eff_obj, "ascendancy_class")
                .or_else(|| {
                    if json_str(eff_obj, "ascendancyId").is_some() {
                        json_str(eff_obj, "scope_class")
                    } else {
                        None
                    }
                })
                .map(ToString::to_string),
            flags,
            stats,
            raw_stats,
            granted_passive_points: json_i64(eff_obj, "grantedPassivePoints"),
            passive_points_granted: json_i64(eff_obj, "passivePointsGranted"),
            weapon_passive_points_granted: json_i64(eff_obj, "weaponPassivePointsGranted"),
            multiple_choice_parent: json_u32(eff_obj, "multipleChoiceParent"),
            neighbors,
            unlock_constraint,
            anoint_recipe,
            variants,
            coverage_status,
            coverage_flags,
            coverage_counts,
            coverage_lines,
            other_matches,
        })
    }

    /// Resolves the effective passive row for `id_str` under an optional class/ascendancy scope:
    /// ascendancy override (`scope = ascendancy_id`) > class override (`scope = class_name`) > base (`scope = ""`).
    fn resolve_effective_passive(
        &self,
        id_str: &str,
        base_row: &EntityRow,
        class_scope: Option<&ResolvedClassScope>,
    ) -> Result<EntityRow> {
        if let Some(cs) = class_scope {
            if let Some(ref asc_id) = cs.ascendancy_id
                && let Some(asc_override) = self.get_entity("passive", id_str, asc_id)?
            {
                return Ok(asc_override);
            }
            if let Some(cls_override) = self.get_entity("passive", id_str, &cs.class_name)? {
                return Ok(cls_override);
            }
        }
        Ok(base_row.clone())
    }

    fn resolve_passive_by_name(
        &self,
        name_query: &str,
        class_scope: Option<&ResolvedClassScope>,
    ) -> Result<(u32, EntityRow, EntityRow, Vec<NodeMatchRef>)> {
        let mut stmt = self.connection().prepare(
            "SELECT kind, id, name, scope, json FROM entities \
             WHERE kind = 'passive' AND LOWER(name) = LOWER(?1)",
        )?;
        let raw_matches: Vec<EntityRow> = stmt
            .query_map(params![name_query], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?
            .map(|res| {
                let (kind, id, name, scope, json_str) = res?;
                let json: JsonValue = serde_json::from_str(&json_str)?;
                Ok(EntityRow {
                    kind,
                    id,
                    name,
                    scope,
                    json,
                })
            })
            .collect::<Result<Vec<_>>>()?;

        if let Some(cs) = class_scope {
            let base_asc_id = cs
                .ascendancy_id
                .as_deref()
                .and_then(|aid| self.lookup_base_ascendancy_id(aid).ok().flatten());

            // Collect unique candidate node IDs whose override for this class/ascendancy OR base
            // name matches `name_query`.
            let mut candidates: BTreeMap<u32, (bool, u8, EntityRow, EntityRow)> = BTreeMap::new();
            for row in raw_matches {
                let scope_relevant = row.scope.is_empty()
                    || row.scope.eq_ignore_ascii_case(&cs.class_name)
                    || cs
                        .ascendancy_id
                        .as_deref()
                        .is_some_and(|a| row.scope.eq_ignore_ascii_case(a));
                if !scope_relevant {
                    continue;
                }
                let Ok(nid) = row.id.parse::<u32>() else {
                    continue;
                };
                if candidates.contains_key(&nid) {
                    continue;
                }
                let Some(base) = self.get_entity("passive", &row.id, "")? else {
                    continue;
                };
                let effective = self.resolve_effective_passive(&row.id, &base, Some(cs))?;
                let effective_name_matches = effective.name.eq_ignore_ascii_case(name_query);
                let compat_rank =
                    passive_class_compat_rank(&effective, cs, base_asc_id.as_deref());
                candidates.insert(nid, (effective_name_matches, compat_rank, effective, base));
            }

            if !candidates.is_empty() {
                let mut ranked: Vec<(u32, bool, u8, EntityRow, EntityRow)> = candidates
                    .into_iter()
                    .map(|(nid, (eff_match, compat_rank, eff, base))| {
                        (nid, eff_match, compat_rank, eff, base)
                    })
                    .collect();
                ranked.sort_by(|a, b| {
                    // M9: Prefer nodes whose effective (post-override) name matches, then
                    // class/ascendancy-compatible nodes over foreign ascendancy nodes, then
                    // higher-priority passive kind, then lowest node ID.
                    b.1.cmp(&a.1)
                        .then_with(|| a.2.cmp(&b.2))
                        .then_with(|| passive_priority(&a.3.json).cmp(&passive_priority(&b.3.json)))
                        .then_with(|| a.0.cmp(&b.0))
                });
                let (nid, _, _, eff, base) = ranked.remove(0);
                let others = ranked
                    .into_iter()
                    .map(|(onid, _, _, oeff, _)| NodeMatchRef {
                        node_id: onid,
                        name: oeff.name,
                        scope: oeff.scope,
                        passive_kind: oeff
                            .json
                            .as_object()
                            .map(|o| classify_passive_kind(o).to_string())
                            .unwrap_or_else(|| "small".to_string()),
                    })
                    .collect();
                return Ok((nid, eff, base, others));
            }
        } else {
            // Without `--class`: prefer base passive matches (`scope == ""`); if none match in
            // base scope (e.g. a class-only override name like "From the Shadows" or "Combatant"),
            // resolve directly from override rows.
            let mut base_matches: Vec<(u32, EntityRow)> = Vec::new();
            let mut override_matches: Vec<(u32, EntityRow)> = Vec::new();
            for row in raw_matches {
                let Ok(nid) = row.id.parse::<u32>() else {
                    continue;
                };
                if row.scope.is_empty() {
                    base_matches.push((nid, row));
                } else {
                    override_matches.push((nid, row));
                }
            }

            if !base_matches.is_empty() {
                base_matches.sort_by(|a, b| {
                    passive_priority(&a.1.json)
                        .cmp(&passive_priority(&b.1.json))
                        .then_with(|| a.0.cmp(&b.0))
                });
                let (nid, row) = base_matches.remove(0);
                let others = base_matches
                    .into_iter()
                    .map(|(onid, orow)| NodeMatchRef {
                        node_id: onid,
                        name: orow.name,
                        scope: orow.scope,
                        passive_kind: orow
                            .json
                            .as_object()
                            .map(|o| classify_passive_kind(o).to_string())
                            .unwrap_or_else(|| "small".to_string()),
                    })
                    .collect();
                return Ok((nid, row.clone(), row, others));
            }

            if !override_matches.is_empty() {
                override_matches.sort_by(|a, b| {
                    passive_priority(&a.1.json)
                        .cmp(&passive_priority(&b.1.json))
                        .then_with(|| a.1.scope.cmp(&b.1.scope))
                        .then_with(|| a.0.cmp(&b.0))
                });
                let (nid, eff) = override_matches.remove(0);
                let base = self
                    .get_entity("passive", &eff.id, "")?
                    .unwrap_or_else(|| eff.clone());
                let others = override_matches
                    .into_iter()
                    .map(|(onid, orow)| NodeMatchRef {
                        node_id: onid,
                        name: orow.name,
                        scope: orow.scope,
                        passive_kind: orow
                            .json
                            .as_object()
                            .map(|o| classify_passive_kind(o).to_string())
                            .unwrap_or_else(|| "small".to_string()),
                    })
                    .collect();
                return Ok((nid, eff, base, others));
            }
        }

        // No exact match: offer helpful FTS5 passive suggestions in the error message.
        let suggestions = self
            .query(
                name_query,
                &QueryOptions {
                    kind: Some("passive".to_string()),
                    scope: None,
                    limit: 5,
                },
            )
            .map(|resp| {
                resp.hits
                    .into_iter()
                    .map(|h| {
                        if h.scope.is_empty() {
                            format!("{} ({})", h.name, h.id)
                        } else {
                            format!("{} ({}, {})", h.name, h.id, h.scope)
                        }
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        if suggestions.is_empty() {
            bail!("passive node '{}' not found", name_query);
        } else {
            bail!(
                "passive node '{}' not found; closest matches: {}",
                name_query,
                suggestions.join(", ")
            );
        }
    }

    fn lookup_base_ascendancy_id(&self, ascendancy_id: &str) -> Result<Option<String>> {
        let json_str: Option<String> = self
            .connection()
            .query_row(
                "SELECT json FROM entities WHERE kind = 'ascendancy' AND LOWER(id) = LOWER(?1) LIMIT 1",
                params![ascendancy_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(json_str) = json_str else {
            return Ok(None);
        };
        let val: JsonValue = serde_json::from_str(&json_str)?;
        Ok(val
            .get("base_ascendancy_id")
            .and_then(JsonValue::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string))
    }

    fn list_passive_overrides(&self, id_str: &str) -> Result<Vec<NodeOverrideSummary>> {
        let mut stmt = self.connection().prepare(
            "SELECT name, scope, json FROM entities \
             WHERE kind = 'passive' AND id = ?1 AND scope != '' \
             ORDER BY scope",
        )?;
        let rows = stmt.query_map(params![id_str], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (name, scope, json_str) = row?;
            let val: JsonValue = serde_json::from_str(&json_str)?;
            let obj = val.as_object();
            out.push(NodeOverrideSummary {
                scope,
                scope_kind: obj.and_then(|o| json_str_val(o, "scope_kind")),
                name,
                stats: obj
                    .map(extract_passive_clean_stats)
                    .unwrap_or_default(),
                override_skill: obj.and_then(|o| json_u32(o, "override_skill")),
            });
        }
        Ok(out)
    }

    fn extract_unlock_constraint(
        &self,
        obj: &JsonMap<String, JsonValue>,
    ) -> Result<Option<UnlockConstraintInfo>> {
        let Some(uc) = obj.get("unlockConstraint").and_then(JsonValue::as_object) else {
            return Ok(None);
        };
        let ascendancy = json_str(uc, "ascendancy").map(ToString::to_string);
        let mut required_nodes = Vec::new();
        if let Some(arr) = uc.get("nodes").and_then(JsonValue::as_array) {
            for val in arr {
                let req_id = match val {
                    JsonValue::Number(n) => n.as_u64().and_then(|x| u32::try_from(x).ok()),
                    JsonValue::String(s) => s.parse::<u32>().ok(),
                    _ => None,
                };
                if let Some(rid) = req_id {
                    let name: Option<String> = self
                        .connection()
                        .query_row(
                            "SELECT name FROM entities WHERE kind = 'passive' AND id = ?1 AND scope = ''",
                            params![rid.to_string()],
                            |r| r.get(0),
                        )
                        .optional()?;
                    required_nodes.push(UnlockRequirementNode { id: rid, name });
                }
            }
        }
        Ok(Some(UnlockConstraintInfo {
            ascendancy,
            required_nodes,
        }))
    }

    fn extract_variants(
        &self,
        id_str: &str,
        obj: &JsonMap<String, JsonValue>,
    ) -> Result<Vec<NodeVariantInfo>> {
        let Some(arr) = obj.get("variantEffects").and_then(JsonValue::as_array) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for eff in arr {
            let Some(eff_obj) = eff.as_object() else {
                continue;
            };
            let Some(effect_id) = json_u32(eff_obj, "effect") else {
                continue;
            };
            let granted_skill_name = eff_obj
                .get("grantedSkill")
                .and_then(JsonValue::as_object)
                .and_then(|gs| json_str(gs, "typeLine"))
                .map(ToString::to_string);
            let stats = eff_obj
                .get("stats")
                .and_then(JsonValue::as_array)
                .map(|sarr| {
                    sarr.iter()
                        .filter_map(JsonValue::as_str)
                        .map(clean_skilltree_stat_text)
                        .collect()
                })
                .unwrap_or_default();

            let vscope = format!("variant:{effect_id}");
            let cov_rows = self.entity_coverage("passive", id_str, &vscope)?;
            let (coverage_status, coverage_counts) = summarize_coverage(&cov_rows);
            let coverage_lines = cov_rows.into_iter().map(CoverageLine::from).collect();

            out.push(NodeVariantInfo {
                effect_id,
                granted_skill_name,
                stats,
                coverage_status,
                coverage_counts,
                coverage_lines,
            });
        }
        out.sort_by_key(|v| v.effect_id);
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Entity extraction helpers (tags, stat text, compact metadata)
// ---------------------------------------------------------------------------

fn round_score(score: f64) -> f64 {
    if score.is_finite() {
        (score * 1000.0).round() / 1000.0
    } else {
        0.0
    }
}

fn json_bool(obj: &JsonMap<String, JsonValue>, key: &str) -> bool {
    obj.get(key).and_then(JsonValue::as_bool).unwrap_or(false)
}

fn json_str<'a>(obj: &'a JsonMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    obj.get(key)
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
}

fn json_str_val(obj: &JsonMap<String, JsonValue>, key: &str) -> Option<String> {
    json_str(obj, key).map(ToString::to_string)
}

fn json_u32(obj: &JsonMap<String, JsonValue>, key: &str) -> Option<u32> {
    obj.get(key)
        .and_then(JsonValue::as_u64)
        .and_then(|v| u32::try_from(v).ok())
}

fn json_i64(obj: &JsonMap<String, JsonValue>, key: &str) -> Option<i64> {
    obj.get(key).and_then(JsonValue::as_i64)
}

fn json_str_vec(obj: &JsonMap<String, JsonValue>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(JsonValue::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn extract_node_flags(obj: &JsonMap<String, JsonValue>) -> NodeFlags {
    let is_class_start = obj
        .get("classStartIndex")
        .and_then(JsonValue::as_array)
        .is_some_and(|a| !a.is_empty());
    NodeFlags {
        is_notable: json_bool(obj, "isNotable"),
        is_keystone: json_bool(obj, "isKeystone"),
        is_jewel_socket: json_bool(obj, "isJewelSocket"),
        is_mastery: json_bool(obj, "isMastery"),
        is_generic_attribute: json_bool(obj, "isGenericAttribute"),
        is_blighted: json_bool(obj, "isBlighted"),
        is_free: json_bool(obj, "isFree"),
        is_multiple_choice: json_bool(obj, "isMultipleChoice"),
        is_multiple_choice_option: json_bool(obj, "isMultipleChoiceOption"),
        is_multiple_choice_variant: json_bool(obj, "isMultipleChoiceVariant"),
        is_class_start,
        is_ascendancy_start: json_bool(obj, "isAscendancyStart"),
    }
}

fn classify_passive_kind(obj: &JsonMap<String, JsonValue>) -> &'static str {
    let f = extract_node_flags(obj);
    if f.is_keystone {
        "keystone"
    } else if f.is_notable {
        "notable"
    } else if f.is_jewel_socket {
        "jewel_socket"
    } else if f.is_ascendancy_start {
        "ascendancy_start"
    } else if f.is_class_start {
        "class_start"
    } else if f.is_mastery {
        "mastery"
    } else if f.is_generic_attribute {
        "attribute"
    } else {
        "small"
    }
}

fn passive_priority(json_val: &JsonValue) -> u8 {
    let Some(obj) = json_val.as_object() else {
        return 9;
    };
    match classify_passive_kind(obj) {
        "keystone" => 0,
        "notable" => 1,
        "jewel_socket" => 2,
        "ascendancy_start" => 3,
        "class_start" => 4,
        "attribute" => 5,
        "small" => 6,
        "mastery" => 7,
        _ => 8,
    }
}

/// Ranks a passive node's compatibility with `class_scope` (lower = better, M9):
/// - `0`: Exact requested ascendancy node or explicit class/ascendancy override for the scope.
/// - `1`: Accessible node (generic main-tree node, same-class ascendancy when no specific
///   ascendancy was requested, or shared parent ascendancy node such as `Witch3` for `Witch3b`).
/// - `2`: Inaccessible sibling ascendancy of the same class (e.g. `Shadow1` for `--class Shadow2`).
/// - `3`: Foreign ascendancy belonging to another class (e.g. `Shadow1` for `--class Witch`).
fn passive_class_compat_rank(
    effective: &EntityRow,
    class_scope: &ResolvedClassScope,
    base_ascendancy_id: Option<&str>,
) -> u8 {
    let obj = effective.json.as_object();
    let node_asc = obj.and_then(|o| json_str(o, "ascendancyId"));
    let node_asc_cls = obj.and_then(|o| {
        json_str(o, "ascendancy_class").or_else(|| {
            if json_str(o, "ascendancyId").is_some() {
                json_str(o, "scope_class")
            } else {
                None
            }
        })
    });

    if let Some(req_asc) = class_scope.ascendancy_id.as_deref() {
        if effective.scope.eq_ignore_ascii_case(req_asc)
            || effective.scope.eq_ignore_ascii_case(&class_scope.class_name)
            || node_asc.is_some_and(|a| a.eq_ignore_ascii_case(req_asc))
        {
            0
        } else if node_asc.is_none()
            || base_ascendancy_id
                .is_some_and(|ba| node_asc.is_some_and(|a| a.eq_ignore_ascii_case(ba)))
        {
            1
        } else if node_asc_cls.is_some_and(|c| c.eq_ignore_ascii_case(&class_scope.class_name)) {
            2
        } else {
            3
        }
    } else if effective.scope.eq_ignore_ascii_case(&class_scope.class_name) {
        0
    } else if node_asc.is_none()
        || node_asc_cls.is_some_and(|c| c.eq_ignore_ascii_case(&class_scope.class_name))
    {
        1
    } else {
        3
    }
}

fn extract_passive_clean_stats(obj: &JsonMap<String, JsonValue>) -> Vec<String> {
    let clean = json_str_vec(obj, "clean_stats");
    if !clean.is_empty() {
        return clean;
    }
    json_str_vec(obj, "stats")
        .into_iter()
        .map(|s| clean_skilltree_stat_text(&s))
        .collect()
}

fn extract_entity_tags(kind: &str, scope: &str, json_val: &JsonValue) -> Vec<String> {
    let Some(obj) = json_val.as_object() else {
        return Vec::new();
    };
    let mut tags: Vec<String> = Vec::new();
    let mut push_unique = |val: &str| {
        if !val.is_empty() && !tags.iter().any(|t| t == val) {
            tags.push(val.to_string());
        }
    };

    match kind {
        "gem" | "support" => {
            if let Some(gt) = json_str(obj, "gem_type") {
                push_unique(gt);
            }
            for t in json_str_vec(obj, "tags") {
                push_unique(&t);
            }
        }
        "skill" => {
            if json_bool(obj, "is_support") {
                push_unique("support");
            }
            if json_bool(obj, "from_item") {
                push_unique("from_item");
            }
            for t in json_str_vec(obj, "skill_types") {
                push_unique(&t);
            }
        }
        "unique" => {
            for key in ["category", "item_type", "base_name", "league"] {
                if let Some(v) = json_str(obj, key) {
                    push_unique(v);
                }
            }
            for t in json_str_vec(obj, "tags") {
                push_unique(&t);
            }
        }
        "base" => {
            if let Some(v) = json_str(obj, "type") {
                push_unique(v);
            }
            if let Some(v) = json_str(obj, "sub_type") {
                push_unique(v);
            }
            for t in json_str_vec(obj, "tags") {
                push_unique(&t);
            }
        }
        "mod" => {
            for key in ["category", "mod_type", "group"] {
                if let Some(v) = json_str(obj, key) {
                    push_unique(v);
                }
            }
            for t in json_str_vec(obj, "mod_tags") {
                push_unique(&t);
            }
        }
        "passive" => {
            push_unique(classify_passive_kind(obj));
            if json_bool(obj, "isBlighted") {
                push_unique("blighted");
            }
            if json_bool(obj, "isFree") {
                push_unique("free");
            }
            if json_bool(obj, "isMultipleChoiceVariant") {
                push_unique("variant");
            }
            if obj.get("unlockConstraint").is_some_and(|v| !v.is_null()) {
                push_unique("unlock_constraint");
            }
            if obj
                .get("recipe")
                .and_then(JsonValue::as_array)
                .is_some_and(|a| !a.is_empty())
            {
                push_unique("anointable");
            }
            if let Some(aid) = json_str(obj, "ascendancyId") {
                push_unique("ascendancy");
                push_unique(aid);
            }
            if let Some(aname) = json_str(obj, "ascendancy_name") {
                push_unique(aname);
            }
            if !scope.is_empty() {
                push_unique("override");
                push_unique(scope);
            }
        }
        "ascendancy" => {
            push_unique("ascendancy");
            if let Some(c) = json_str(obj, "class") {
                push_unique(c);
            }
            if let Some(id) = json_str(obj, "id") {
                push_unique(id);
            }
        }
        "quest_reward" => {
            if let Some(d) = json_str(obj, "description") {
                push_unique(d);
            }
            if let Some(a) = json_str(obj, "area") {
                push_unique(a);
            }
        }
        "config_option" => {
            if let Some(s) = json_str(obj, "section") {
                push_unique(s);
            }
            if let Some(t) = json_str(obj, "type") {
                push_unique(t);
            }
        }
        "inventory_slot" => {
            push_unique("slot");
            if let Some(id) = json_str(obj, "id") {
                push_unique(id);
            }
        }
        _ => {}
    }

    if obj.contains_key("_overlay") {
        for t in json_str_vec(obj, "tags") {
            push_unique(&t);
        }
        push_unique("overlay");
    }
    tags
}

fn extract_entity_stats(kind: &str, json_val: &JsonValue) -> Vec<String> {
    let Some(obj) = json_val.as_object() else {
        return Vec::new();
    };
    match kind {
        "passive" => {
            let mut stats = extract_passive_clean_stats(obj);
            if stats.is_empty()
                && let Some(veffs) = obj.get("variantEffects").and_then(JsonValue::as_array)
            {
                for eff in veffs {
                    let eff_id = eff.get("effect").and_then(JsonValue::as_u64);
                    if let Some(sarr) = eff.get("stats").and_then(JsonValue::as_array) {
                        for st in sarr.iter().filter_map(JsonValue::as_str) {
                            let clean = clean_skilltree_stat_text(st);
                            if let Some(id) = eff_id {
                                stats.push(format!("[Variant {id}] {clean}"));
                            } else {
                                stats.push(clean);
                            }
                        }
                    }
                }
            }
            stats
        }
        "gem" | "support" | "skill" => {
            let mut out = Vec::new();
            if let Some(desc) = json_str(obj, "description") {
                out.push(desc.to_string());
            }
            for desc in json_str_vec(obj, "additional_descriptions") {
                if !out.iter().any(|existing| existing == &desc) {
                    out.push(desc);
                }
            }
            if let Some(stat_sets) = obj.get("stat_sets").and_then(JsonValue::as_array) {
                for ss in stat_sets {
                    if let Some(lines) = ss.get("described_lines").and_then(JsonValue::as_array) {
                        for line in lines.iter().filter_map(JsonValue::as_str) {
                            if !line.is_empty() && !out.iter().any(|existing| existing == line) {
                                out.push(line.to_string());
                            }
                        }
                    }
                }
            }
            out
        }
        "unique" => {
            let mut out = Vec::new();
            for key in [
                "buff_lines",
                "enchant_lines",
                "rune_lines",
                "implicit_lines",
                "explicit_lines",
            ] {
                for line in json_str_vec(obj, key) {
                    if !out.iter().any(|existing| existing == &line) {
                        out.push(line);
                    }
                }
            }
            if out.is_empty()
                && let Some(raw) = json_str(obj, "raw")
            {
                let name = json_str(obj, "name").unwrap_or("");
                let base_name = json_str(obj, "base_name");
                let (imp, exp) = extract_overlay_unique_lines_from_raw(raw, name, base_name);
                for line in imp.into_iter().chain(exp) {
                    if !out.iter().any(|existing| existing == &line) {
                        out.push(line);
                    }
                }
            }
            out
        }
        "base" => json_str_vec(obj, "implicit_lines"),
        "mod" => json_str_vec(obj, "lines"),
        "ascendancy" => {
            let name = json_str(obj, "name").unwrap_or("");
            let cls = json_str(obj, "class").unwrap_or("");
            let node_count = obj
                .get("node_count")
                .and_then(JsonValue::as_u64)
                .unwrap_or(0);
            let ov_count = obj
                .get("override_pairs")
                .and_then(JsonValue::as_object)
                .map(JsonMap::len)
                .unwrap_or(0);
            vec![format!(
                "{name} ascendancy for {cls} ({node_count} nodes, {ov_count} overrides)"
            )]
        }
        "quest_reward" => {
            let mut out = Vec::new();
            if let Some(stat) = json_str(obj, "stat") {
                for line in stat.lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        out.push(trimmed.to_string());
                    }
                }
            }
            let qp = obj
                .get("quest_points")
                .and_then(JsonValue::as_u64)
                .unwrap_or(0);
            if qp > 0 {
                out.push(format!("+{qp} Weapon Set Passive Skill Points"));
            }
            for opt in json_str_vec(obj, "options") {
                out.push(format!("Option: {opt}"));
            }
            out
        }
        "config_option" => {
            let mut out = Vec::new();
            if let Some(lbl) = json_str(obj, "clean_label") {
                out.push(lbl.to_string());
            }
            if let Some(tip) = json_str(obj, "tooltip") {
                out.push(tip.to_string());
            }
            out
        }
        "inventory_slot" => {
            let inv_id = json_str(obj, "id").unwrap_or("");
            let slot_x = obj.get("slot_x").and_then(JsonValue::as_u64).unwrap_or(0);
            vec![format!("inventory_id={inv_id} slot_x={slot_x}")]
        }
        _ => Vec::new(),
    }
}

fn build_entity_metadata(kind: &str, json_val: &JsonValue) -> JsonValue {
    let Some(obj) = json_val.as_object() else {
        return json!({});
    };
    let mut meta = JsonMap::new();

    let copy_if_present = |dst: &mut JsonMap<String, JsonValue>, src_key: &str, dst_key: &str| {
        if let Some(v) = obj.get(src_key)
            && !v.is_null()
        {
            dst.insert(dst_key.to_string(), v.clone());
        }
    };

    match kind {
        "passive" => {
            meta.insert("passive_kind".to_string(), json!(classify_passive_kind(obj)));
            copy_if_present(&mut meta, "skill", "node_id");
            copy_if_present(&mut meta, "id", "ggg_id");
            copy_if_present(&mut meta, "ascendancyId", "ascendancy_id");
            copy_if_present(&mut meta, "ascendancy_name", "ascendancy_name");
            copy_if_present(&mut meta, "ascendancy_class", "ascendancy_class");
            copy_if_present(&mut meta, "recipe", "anoint_recipe");
            copy_if_present(&mut meta, "unlockConstraint", "unlock_constraint");
            copy_if_present(&mut meta, "base_name", "base_name");
            copy_if_present(&mut meta, "override_skill", "override_skill");
            copy_if_present(&mut meta, "grantedPassivePoints", "granted_passive_points");
            copy_if_present(
                &mut meta,
                "weaponPassivePointsGranted",
                "weapon_passive_points_granted",
            );
            copy_if_present(&mut meta, "coverage_summary", "coverage_summary");
        }
        "gem" | "support" => {
            copy_if_present(&mut meta, "pob_id", "pob_id");
            copy_if_present(&mut meta, "granted_effect_id", "granted_effect_id");
            copy_if_present(
                &mut meta,
                "additional_granted_effect_ids",
                "additional_granted_effect_ids",
            );
            copy_if_present(&mut meta, "gem_type", "gem_type");
            copy_if_present(&mut meta, "gem_family", "gem_family");
            copy_if_present(&mut meta, "tier", "tier");
            copy_if_present(&mut meta, "is_support", "is_support");
            copy_if_present(&mut meta, "req_str", "req_str");
            copy_if_present(&mut meta, "req_dex", "req_dex");
            copy_if_present(&mut meta, "req_int", "req_int");
            copy_if_present(&mut meta, "natural_max_level", "natural_max_level");
            copy_if_present(&mut meta, "cast_time", "cast_time");
            copy_if_present(&mut meta, "tag_string", "tag_string");
            copy_if_present(&mut meta, "skill_types", "skill_types");
            copy_if_present(&mut meta, "minion_skill_types", "minion_skill_types");
            copy_if_present(&mut meta, "ignore_minion_types", "ignore_minion_types");
            copy_if_present(&mut meta, "support_gems_only", "support_gems_only");
            copy_if_present(&mut meta, "cannot_be_supported", "cannot_be_supported");
            copy_if_present(&mut meta, "is_trigger", "is_trigger");
        }
        "skill" => {
            copy_if_present(&mut meta, "is_support", "is_support");
            copy_if_present(&mut meta, "from_item", "from_item");
            copy_if_present(&mut meta, "cast_time", "cast_time");
            copy_if_present(&mut meta, "levels_count", "levels_count");
            copy_if_present(&mut meta, "skill_types", "skill_types");
            copy_if_present(&mut meta, "minion_skill_types", "minion_skill_types");
            copy_if_present(&mut meta, "ignore_minion_types", "ignore_minion_types");
            copy_if_present(&mut meta, "support_gems_only", "support_gems_only");
            copy_if_present(&mut meta, "cannot_be_supported", "cannot_be_supported");
            copy_if_present(&mut meta, "is_trigger", "is_trigger");
        }
        "unique" => {
            copy_if_present(&mut meta, "full_name", "full_name");
            copy_if_present(&mut meta, "base_name", "base_name");
            copy_if_present(&mut meta, "item_type", "item_type");
            copy_if_present(&mut meta, "category", "category");
            copy_if_present(&mut meta, "league", "league");
            copy_if_present(&mut meta, "variants", "variants");
        }
        "base" => {
            copy_if_present(&mut meta, "type", "item_type");
            copy_if_present(&mut meta, "sub_type", "sub_type");
            copy_if_present(&mut meta, "socket_limit", "socket_limit");
            copy_if_present(&mut meta, "quality", "quality");
            copy_if_present(&mut meta, "hidden", "hidden");
            copy_if_present(&mut meta, "req", "req");
            copy_if_present(&mut meta, "weapon", "weapon");
            copy_if_present(&mut meta, "armour", "armour");
            copy_if_present(&mut meta, "flask", "flask");
            copy_if_present(&mut meta, "charm", "charm");
        }
        "mod" => {
            copy_if_present(&mut meta, "category", "category");
            copy_if_present(&mut meta, "mod_type", "mod_type");
            copy_if_present(&mut meta, "affix", "affix");
            copy_if_present(&mut meta, "group", "group");
            copy_if_present(&mut meta, "level", "level");
            copy_if_present(&mut meta, "mod_tags", "mod_tags");
        }
        "ascendancy" => {
            copy_if_present(&mut meta, "class", "class");
            copy_if_present(&mut meta, "base_ascendancy_id", "base_ascendancy_id");
            copy_if_present(&mut meta, "class_integer_id", "class_integer_id");
            copy_if_present(&mut meta, "class_start_node_id", "class_start_node_id");
            copy_if_present(&mut meta, "ascend_class_id", "ascend_class_id");
            copy_if_present(&mut meta, "start_node_id", "start_node_id");
            copy_if_present(&mut meta, "node_count", "node_count");
            if let Some(op) = obj.get("override_pairs").and_then(JsonValue::as_object) {
                meta.insert("override_count".to_string(), json!(op.len()));
            }
            copy_if_present(&mut meta, "coverage_summary", "coverage_summary");
        }
        "quest_reward" => {
            copy_if_present(&mut meta, "act", "act");
            copy_if_present(&mut meta, "area", "area");
            copy_if_present(&mut meta, "info", "info");
            copy_if_present(&mut meta, "quest_points", "quest_points");
            copy_if_present(&mut meta, "area_level", "area_level");
            copy_if_present(&mut meta, "config_var", "config_var");
            copy_if_present(&mut meta, "use_config", "use_config");
        }
        "config_option" => {
            copy_if_present(&mut meta, "section", "section");
            copy_if_present(&mut meta, "var", "var");
            copy_if_present(&mut meta, "type", "option_type");
            copy_if_present(&mut meta, "default_state", "default_state");
            copy_if_present(&mut meta, "default_index", "default_index");
        }
        "inventory_slot" => {
            copy_if_present(&mut meta, "id", "inventory_id");
            copy_if_present(&mut meta, "slot_x", "slot_x");
        }
        _ => {}
    }

    copy_if_present(&mut meta, "_overlay", "overlay");
    JsonValue::Object(meta)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts5_builder_handles_punctuation_phrases_prefixes_and_operators() {
        assert_eq!(
            build_fts5_match_expr("Target: Cadigan's Forge").unwrap(),
            r#""Target:" "Cadigan's" "Forge""#
        );
        assert_eq!(
            build_fts5_match_expr("Battle-hardened").unwrap(),
            r#""Battle-hardened""#
        );
        assert_eq!(
            build_fts5_match_expr(r#""additional Weapon Set" +10%"#).unwrap(),
            r#""additional Weapon Set" "+10%""#
        );
        assert_eq!(
            build_fts5_match_expr("poison OR bleed*").unwrap(),
            r#""poison" OR "bleed"*"#
        );
        // Leading/trailing/duplicate operators are stripped safely.
        assert_eq!(
            build_fts5_match_expr("OR poison OR OR bleed AND").unwrap(),
            r#""poison" OR "bleed""#
        );
        // Lowercase "or" is treated as a literal term, not an operator.
        assert_eq!(
            build_fts5_match_expr("Rare or Unique").unwrap(),
            r#""Rare" "or" "Unique""#
        );
        // Pure punctuation or empty fails cleanly.
        assert!(build_fts5_match_expr("   ").is_err());
        assert!(build_fts5_match_expr("+ - : /").is_err());
    }

    #[test]
    fn normalize_kind_validates_known_kinds() {
        assert_eq!(normalize_entity_kind("GEM").unwrap(), "gem");
        assert_eq!(normalize_entity_kind("Passive").unwrap(), "passive");
        assert_eq!(normalize_entity_kind("ascendancy").unwrap(), "ascendancy");
        assert!(normalize_entity_kind("gems").is_err());
        assert!(normalize_entity_kind("banana").is_err());
    }

    #[test]
    fn summarize_coverage_classifies_all_states() {
        let mk = |status: &str| CoverageRow {
            kind: "passive".to_string(),
            id: "1".to_string(),
            scope: String::new(),
            line: "x".to_string(),
            status: status.to_string(),
        };
        assert_eq!(summarize_coverage(&[]).0, CoverageOverallStatus::NoLines);
        assert_eq!(
            summarize_coverage(&[mk("full"), mk("full")]).0,
            CoverageOverallStatus::Full
        );
        assert_eq!(
            summarize_coverage(&[mk("none"), mk("none")]).0,
            CoverageOverallStatus::None
        );
        assert_eq!(
            summarize_coverage(&[mk("full"), mk("none")]).0,
            CoverageOverallStatus::Partial
        );
        assert_eq!(
            summarize_coverage(&[mk("partial")]).0,
            CoverageOverallStatus::Partial
        );
    }
}
