use std::collections::BTreeSet;

use anyhow::{Context, Result, bail};
use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlValue;
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::db::query_extract::{build_entity_metadata, extract_entity_stats, extract_entity_tags};
use crate::db::{
    ActFilter, CoverageLine, EntityRow, IndexDb, RawEntityRow, VALID_ENTITY_KINDS,
    decode_entity_row, load_base_level_requirements,
};
use crate::ingest::{clean_skilltree_stat_text, fold_diacritics_lower};

pub use crate::db::query_types::{
    CoverageOverallStatus, NodeCoverageFlags, NodeFlags, NodeInspection, NodeMatchRef,
    NodeNeighbor, NodeOverrideSummary, NodeVariantInfo, OverrideBaseInfo, QueryHit, QueryOptions,
    QueryResponse, ResolvedClassScope, UnlockConstraintInfo, UnlockRequirementNode,
    summarize_coverage,
};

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

    let mut out: Vec<String> = Vec::new();
    let mut pending_op: Option<&str> = None;
    for (idx, segment) in trimmed.split('"').enumerate() {
        let is_phrase = idx % 2 == 1;
        let tokens: Vec<&str> = if is_phrase {
            vec![segment]
        } else {
            segment.split_whitespace().collect()
        };
        for token in tokens {
            if !is_phrase && matches!(token, "OR" | "AND") {
                pending_op = (!out.is_empty()).then_some(token);
                continue;
            }
            let body = if is_phrase {
                token
            } else {
                token.trim_end_matches('*')
            };
            if !body.chars().any(char::is_alphanumeric) {
                continue;
            }
            out.extend(pending_op.take().map(ToString::to_string));
            let wildcard = if body.len() < token.len() { "*" } else { "" };
            out.push(format!("\"{body}\"{wildcard}"));
        }
    }

    if out.is_empty() {
        bail!("query '{}' contains no searchable alphanumeric terms", raw);
    }

    Ok(out.join(" "))
}

const STATLESS_MASTERY_PASSIVE_SQL: &str = "(e.kind = 'passive' AND (e.flags & 8) != 0)";

const ENTITY_RANK_BOOST_SQL: &str = "CASE e.rank_tier WHEN 0 THEN 6.0 WHEN 1 THEN 2.0 ELSE 0.0 END";

fn push_kind_scope_filter(
    sql: &mut String,
    bind: &mut Vec<SqlValue>,
    table_prefix: &str,
    kind: Option<&str>,
    scope: Option<&str>,
) {
    if let Some(k) = kind {
        bind.push(k.to_string().into());
        sql.push_str(&format!(" AND {table_prefix}kind = ?{}", bind.len()));
    }
    if let Some(sc) = scope {
        bind.push(sc.to_string().into());
        sql.push_str(&format!(
            " AND LOWER({table_prefix}scope) = LOWER(?{})",
            bind.len()
        ));
    }
}

fn resolve_ascendancy_class(obj: &JsonMap<String, JsonValue>) -> Option<&str> {
    json_str(obj, "ascendancy_class")
        .or_else(|| json_str(obj, "ascendancyId").and_then(|_| json_str(obj, "scope_class")))
}

impl IndexDb {
    /// Performs a ranked FTS5 lookup over `search_fts` + `entities` + `coverage` (§6.9).
    ///
    /// Exact `entities.id` matches (subject to `--kind` and `--scope`) are surfaced first,
    /// followed by BM25-ranked FTS5 matches (weighting `name` > `tags` > `body`, with exact
    /// case-insensitive name boost, entity prominence tiering, stat-less mastery placeholder
    /// exclusion/demotion unless `"mastery"` is queried, and deterministic tie-breaking).
    pub fn query(&self, text: &str, opts: &QueryOptions) -> Result<QueryResponse> {
        self.query_with_act_filter(text, opts, None)
    }

    /// Performs a ranked FTS5 lookup optionally filtered to entities available by `act_filter`.
    pub fn query_with_act_filter(
        &self,
        text: &str,
        opts: &QueryOptions,
        act_filter: Option<&ActFilter>,
    ) -> Result<QueryResponse> {
        let query = text.trim();
        let fts_expr = build_fts5_match_expr(query)?;
        let kind = match opts.kind.as_deref() {
            Some(k) if !k.trim().is_empty() => Some(normalize_entity_kind(k)?),
            _ => None,
        };
        let scope = opts.scope.as_deref().map(|s| s.trim().to_string());

        let mut hits: Vec<QueryHit> = Vec::new();
        if opts.limit > 0 {
            let filters = (kind.as_deref(), scope.as_deref());
            for (row, score) in
                self.ranked_rows(query, &fts_expr, filters, opts.limit, act_filter)?
            {
                let coverage = self.entity_coverage(&row.kind, &row.id, &row.scope)?;
                hits.push(build_query_hit(row, score, coverage));
            }
        }
        Ok(QueryResponse {
            query: query.to_string(),
            fts_expr,
            kind,
            scope,
            milestone: act_filter.map(|af| af.milestone.clone()),
            limit: opts.limit,
            total_returned: hits.len(),
            hits,
        })
    }

    fn ranked_rows(
        &self,
        query: &str,
        fts_expr: &str,
        (kind, scope): (Option<&str>, Option<&str>),
        limit: usize,
        act_filter: Option<&ActFilter>,
    ) -> Result<Vec<(EntityRow, f64)>> {
        let need_bases = act_filter.is_some() && kind.is_none_or(|k| k == "unique");
        let base_levels = need_bases
            .then(|| load_base_level_requirements(self))
            .transpose()?;
        let is_allowed = |row: &EntityRow| {
            act_filter.is_none_or(|af| af.allows_entity(&row.kind, &row.json, base_levels.as_ref()))
        };
        let mut ranked: Vec<(EntityRow, f64)> = Vec::new();

        let mut sql = String::from(
            "SELECT kind, id, name, scope, json, 1000.0 FROM entities WHERE id = ?1 COLLATE NOCASE",
        );
        let mut bind: Vec<SqlValue> = vec![query.to_string().into()];
        push_kind_scope_filter(&mut sql, &mut bind, "", kind, scope);
        let exact_limit = if act_filter.is_some() {
            limit.saturating_mul(4).max(40)
        } else {
            limit
        };
        bind.push((exact_limit as i64).into());
        sql.push_str(&format!(
            " ORDER BY CASE WHEN scope = '' THEN 0 ELSE 1 END ASC, kind ASC, scope ASC LIMIT ?{}",
            bind.len()
        ));
        self.collect_ranked_rows(&sql, bind, limit, &is_allowed, &mut ranked)?;
        if ranked.len() >= limit {
            return Ok(ranked);
        }

        let mentions_mastery = query.to_ascii_lowercase().contains("mastery");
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
        let mut bind: Vec<SqlValue> = vec![fts_expr.to_string().into()];
        push_kind_scope_filter(&mut sql, &mut bind, "search_fts.", kind, scope);
        let mastery_order = if mentions_mastery {
            format!("CASE WHEN {STATLESS_MASTERY_PASSIVE_SQL} THEN 1 ELSE 0 END ASC, ")
        } else {
            sql.push_str(&format!(" AND NOT {STATLESS_MASTERY_PASSIVE_SQL}"));
            String::new()
        };
        let fetch_limit = if act_filter.is_some() {
            limit.saturating_mul(8).clamp(80, 600)
        } else {
            limit
        };
        bind.push(query.to_string().into());
        bind.push((fetch_limit as i64).into());
        sql.push_str(&format!(
            " ORDER BY {mastery_order}\
             CASE WHEN e.name = ?{} COLLATE NOCASE THEN 0 ELSE 1 END ASC, \
             (score + {ENTITY_RANK_BOOST_SQL}) DESC, \
             e.rank_tier ASC, \
             CASE WHEN e.scope = '' THEN 0 ELSE 1 END ASC, \
             e.kind ASC, e.id ASC, e.scope ASC LIMIT ?{}",
            bind.len() - 1,
            bind.len()
        ));
        self.collect_ranked_rows(&sql, bind, limit, &is_allowed, &mut ranked)?;
        Ok(ranked)
    }

    /// Appends allowed rows until `ranked` holds `limit`, skipping rows an earlier call returned.
    fn collect_ranked_rows(
        &self,
        sql: &str,
        bind: Vec<SqlValue>,
        limit: usize,
        is_allowed: &impl Fn(&EntityRow) -> bool,
        ranked: &mut Vec<(EntityRow, f64)>,
    ) -> Result<()> {
        let earlier = ranked.len();
        let mut stmt = self.connection().prepare_cached(sql)?;
        let mut rows = stmt.query(params_from_iter(bind))?;
        while ranked.len() < limit
            && let Some(r) = rows.next()?
        {
            let score = r.get(5)?;
            let row = decode_entity_row((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))?;
            let is_repeat = ranked[..earlier].iter().any(|(seen, _)| {
                seen.kind == row.kind && seen.id == row.id && seen.scope == row.scope
            });
            if !is_repeat && is_allowed(&row) {
                ranked.push((row, score));
            }
        }
        Ok(())
    }

    /// Resolves a class name (e.g. `"Shadow"`, `"Duelist"`), ascendancy ID (e.g. `"Witch3b"`,
    /// `"Shadow2"`), or ascendancy display name (e.g. `"Abyssal Lich"`, `"Master at Arms"`)
    /// against the `ascendancy` rows in `data/poe2.db`.
    pub fn resolve_class_scope(&self, input: &str) -> Result<ResolvedClassScope> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            bail!("--class value must not be empty");
        }

        let ascendancies: Vec<(String, String, String)> = self.rows(
            "SELECT id, name, scope FROM entities WHERE kind = 'ascendancy' ORDER BY scope, id",
            [],
        )?;
        let classes: BTreeSet<&str> = ascendancies.iter().map(|a| a.2.as_str()).collect();
        if let Some(class_name) = classes.iter().find(|c| c.eq_ignore_ascii_case(trimmed)) {
            return Ok(ResolvedClassScope {
                requested: trimmed.to_string(),
                class_name: class_name.to_string(),
                ascendancy_id: None,
                ascendancy_name: None,
            });
        }
        if let Some((id, name, class_name)) = ascendancies.iter().find(|(id, name, _)| {
            id.eq_ignore_ascii_case(trimmed) || name.eq_ignore_ascii_case(trimmed)
        }) {
            return Ok(ResolvedClassScope {
                requested: trimmed.to_string(),
                class_name: class_name.clone(),
                ascendancy_id: Some(id.clone()),
                ascendancy_name: Some(name.clone()),
            });
        }

        bail!(
            "unknown class or ascendancy '{}'; playable classes: {} (ascendancy IDs/names such as Shadow2, Duelist1, Witch3b, or 'Abyssal Lich' are also accepted)",
            trimmed,
            classes.into_iter().collect::<Vec<_>>().join(", ")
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
        let class_scope = resolved_class.as_ref();

        let (node_id, effective_row, base_row, other_matches) =
            if let Ok(parsed_id) = trimmed.parse::<u32>() {
                let id_str = parsed_id.to_string();
                let base = self
                    .get_entity("passive", &id_str, "")?
                    .with_context(|| format!("passive node {parsed_id} not found"))?;
                let effective = self
                    .effective_passive(&id_str, class_scope)?
                    .unwrap_or_else(|| base.clone());
                (parsed_id, effective, base, Vec::new())
            } else {
                self.resolve_passive_by_name(trimmed, class_scope)?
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
        let base_node = override_applied.then(|| OverrideBaseInfo {
            base_name: base_row.name.clone(),
            base_stats: extract_passive_clean_stats(base_obj),
            override_skill: json_u32(eff_obj, "override_skill"),
            scope_kind: json_string(eff_obj, "scope_kind"),
            scope_class: json_string(eff_obj, "scope_class"),
        });

        let mut neighbors = Vec::new();
        for nbr_id in self.passive_neighbors(node_id)? {
            let row = self.effective_passive(&nbr_id.to_string(), class_scope)?;
            neighbors.push(NodeNeighbor {
                node_id: nbr_id,
                passive_kind: row.as_ref().map_or("unknown", row_passive_kind).to_string(),
                name: row.as_ref().map(|r| r.name.clone()).unwrap_or_default(),
                scope: row.map(|r| r.scope).unwrap_or_default(),
            });
        }

        let coverage_lines = self.entity_coverage("passive", &id_str, &effective_row.scope)?;
        let (coverage_status, coverage_counts) = summarize_coverage(&coverage_lines);
        let coverage_flags = match eff_obj
            .get("coverage_summary")
            .and_then(JsonValue::as_object)
        {
            Some(summary) => NodeCoverageFlags {
                unknown: json_bool(summary, "unknown"),
                extra: json_bool(summary, "extra"),
            },
            None => NodeCoverageFlags {
                unknown: coverage_counts.none > 0,
                extra: coverage_counts.partial > 0,
            },
        };

        Ok(NodeInspection {
            node_id,
            ggg_id: json_str(eff_obj, "id")
                .or_else(|| json_str(base_obj, "id"))
                .unwrap_or(&id_str)
                .to_string(),
            passive_kind: classify_passive_kind(eff_obj).to_string(),
            requested_class: class_scope.map(|c| c.requested.clone()),
            override_applied,
            base_node,
            available_overrides: self.list_passive_overrides(&id_str)?,
            ascendancy_id: json_string(eff_obj, "ascendancyId"),
            ascendancy_name: json_string(eff_obj, "ascendancy_name"),
            ascendancy_class: resolve_ascendancy_class(eff_obj).map(ToString::to_string),
            flags: extract_node_flags(eff_obj),
            stats: extract_passive_clean_stats(eff_obj),
            raw_stats: json_str_vec(eff_obj, "stats"),
            granted_passive_points: json_i64(eff_obj, "grantedPassivePoints"),
            passive_points_granted: json_i64(eff_obj, "passivePointsGranted"),
            weapon_passive_points_granted: json_i64(eff_obj, "weaponPassivePointsGranted"),
            multiple_choice_parent: json_u32(eff_obj, "multipleChoiceParent"),
            neighbors,
            unlock_constraint: self.extract_unlock_constraint(eff_obj)?,
            anoint_recipe: json_str_vec(eff_obj, "recipe"),
            variants: self.extract_variants(&id_str, eff_obj)?,
            coverage_status,
            coverage_flags,
            coverage_counts,
            coverage_lines,
            other_matches,
            name: effective_row.name,
            resolved_scope: effective_row.scope,
            resolved_class,
        })
    }

    /// Resolves the effective passive row for `id_str` under an optional class/ascendancy scope:
    /// ascendancy override (`scope = ascendancy_id`) > class override (`scope = class_name`) > base (`scope = ""`).
    fn effective_passive(
        &self,
        id_str: &str,
        class_scope: Option<&ResolvedClassScope>,
    ) -> Result<Option<EntityRow>> {
        if let Some(cs) = class_scope {
            for scope in cs.ascendancy_id.iter().chain([&cs.class_name]) {
                if let Some(row) = self.get_entity("passive", id_str, scope)? {
                    return Ok(Some(row));
                }
            }
        }
        self.get_entity("passive", id_str, "")
    }

    fn resolve_passive_by_name(
        &self,
        name_query: &str,
        class_scope: Option<&ResolvedClassScope>,
    ) -> Result<(u32, EntityRow, EntityRow, Vec<NodeMatchRef>)> {
        let mut raw_matches: Vec<RawEntityRow> = self.rows(
            "SELECT kind, id, name, scope, json FROM entities \
             WHERE kind = 'passive' AND name = ?1 COLLATE NOCASE",
            [name_query],
        )?;
        if raw_matches.is_empty() {
            let folded = fold_diacritics_lower(name_query);
            raw_matches = self.rows(
                "SELECT kind, id, name, scope, json FROM entities WHERE kind = 'passive'",
                [],
            )?;
            raw_matches.retain(|(_, _, name, _, _)| fold_diacritics_lower(name) == folded);
        }
        let mut matches: Vec<(u32, EntityRow)> = Vec::new();
        for raw in raw_matches {
            let row = decode_entity_row(raw)?;
            if let Ok(node_id) = row.id.parse() {
                matches.push((node_id, row));
            }
        }

        if let Some(cs) = class_scope {
            matches = self.rank_passives_for_class(name_query, cs, &matches)?;
        } else {
            if matches.iter().any(|(_, row)| row.scope.is_empty()) {
                matches.retain(|(_, row)| row.scope.is_empty());
            }
            matches.sort_by_cached_key(|(id, row)| {
                (passive_priority(&row.json), row.scope.clone(), *id)
            });
        }

        let mut matches = matches.into_iter();
        if let Some((node_id, effective)) = matches.next() {
            let base = self
                .get_entity("passive", &effective.id, "")?
                .unwrap_or_else(|| effective.clone());
            let others = matches
                .map(|(node_id, row)| NodeMatchRef {
                    node_id,
                    passive_kind: row_passive_kind(&row).to_string(),
                    name: row.name,
                    scope: row.scope,
                })
                .collect();
            return Ok((node_id, effective, base, others));
        }

        let suggestions: Vec<String> = self
            .query(
                name_query,
                &QueryOptions {
                    kind: Some("passive".to_string()),
                    scope: None,
                    limit: 5,
                },
            )
            .map(|resp| resp.hits)
            .unwrap_or_default()
            .into_iter()
            .map(|h| {
                if h.scope.is_empty() {
                    format!("{} ({})", h.name, h.id)
                } else {
                    format!("{} ({}, {})", h.name, h.id, h.scope)
                }
            })
            .collect();
        if suggestions.is_empty() {
            bail!("passive node '{}' not found", name_query);
        }
        bail!(
            "passive node '{}' not found; closest matches: {}",
            name_query,
            suggestions.join(", ")
        );
    }

    /// Resolves name matches visible to `cs` to their effective rows, best class fit first.
    fn rank_passives_for_class(
        &self,
        name_query: &str,
        cs: &ResolvedClassScope,
        matches: &[(u32, EntityRow)],
    ) -> Result<Vec<(u32, EntityRow)>> {
        let base_asc_id: Option<String> = cs.ascendancy_id.as_deref().and_then(|asc_id| {
            self.connection()
                .query_row(
                    "SELECT json_extract(json, '$.base_ascendancy_id') FROM entities \
                     WHERE kind = 'ascendancy' AND id = ?1",
                    [asc_id],
                    |r| r.get(0),
                )
                .ok()
        });
        let candidate_ids: BTreeSet<u32> = matches
            .iter()
            .filter(|(_, row)| {
                row.scope.is_empty()
                    || row.scope.eq_ignore_ascii_case(&cs.class_name)
                    || cs
                        .ascendancy_id
                        .as_deref()
                        .is_some_and(|a| row.scope.eq_ignore_ascii_case(a))
            })
            .map(|(node_id, _)| *node_id)
            .collect();

        let mut ranked = Vec::with_capacity(candidate_ids.len());
        for node_id in candidate_ids {
            let Some(row) = self.effective_passive(&node_id.to_string(), Some(cs))? else {
                continue;
            };
            let sort_key = (
                !row.name.eq_ignore_ascii_case(name_query),
                passive_class_compat_rank(&row, cs, base_asc_id.as_deref()),
                passive_priority(&row.json),
                node_id,
            );
            ranked.push((sort_key, row));
        }
        ranked.sort_by_key(|(sort_key, _)| *sort_key);
        Ok(ranked
            .into_iter()
            .map(|((_, _, _, node_id), row)| (node_id, row))
            .collect())
    }

    fn list_passive_overrides(&self, id_str: &str) -> Result<Vec<NodeOverrideSummary>> {
        let rows: Vec<RawEntityRow> = self.rows(
            "SELECT kind, id, name, scope, json FROM entities \
             WHERE kind = 'passive' AND id = ?1 AND scope != '' \
             ORDER BY scope",
            [id_str],
        )?;
        rows.into_iter()
            .map(|raw| {
                let row = decode_entity_row(raw)?;
                let obj = row.json.as_object();
                Ok(NodeOverrideSummary {
                    scope_kind: obj.and_then(|o| json_string(o, "scope_kind")),
                    stats: obj.map(extract_passive_clean_stats).unwrap_or_default(),
                    override_skill: obj.and_then(|o| json_u32(o, "override_skill")),
                    scope: row.scope,
                    name: row.name,
                })
            })
            .collect()
    }

    fn extract_unlock_constraint(
        &self,
        obj: &JsonMap<String, JsonValue>,
    ) -> Result<Option<UnlockConstraintInfo>> {
        let Some(uc) = obj.get("unlockConstraint").and_then(JsonValue::as_object) else {
            return Ok(None);
        };
        let mut required_nodes = Vec::new();
        for id in uc
            .get("nodes")
            .and_then(JsonValue::as_array)
            .into_iter()
            .flatten()
            .filter_map(value_as_u32)
        {
            let name = match self.get_entity("passive", &id.to_string(), "")? {
                Some(row) => Some(row.name),
                None => self.variant_effect_name(id)?,
            };
            required_nodes.push(UnlockRequirementNode { id, name });
        }
        Ok(Some(UnlockConstraintInfo {
            ascendancy: json_string(uc, "ascendancy"),
            required_nodes,
        }))
    }

    /// Names a variant effect that has no passive row of its own, falling back to its parent node.
    fn variant_effect_name(&self, effect_id: u32) -> Result<Option<String>> {
        let rows = self.rows(
            "SELECT COALESCE(NULLIF(json_extract(eff.value, '$.variant_name'), ''), e.name) \
             FROM entities e, json_each(e.json, '$.variantEffects') eff \
             WHERE e.kind = 'passive' AND e.scope = '' AND e.json LIKE '%\"variantEffects\"%' \
               AND json_extract(eff.value, '$.effect') = ?1",
            [effect_id],
        )?;
        Ok(rows.into_iter().next().map(|(name,)| name))
    }

    fn extract_variants(
        &self,
        id_str: &str,
        obj: &JsonMap<String, JsonValue>,
    ) -> Result<Vec<NodeVariantInfo>> {
        let mut out = Vec::new();
        for eff_obj in obj
            .get("variantEffects")
            .and_then(JsonValue::as_array)
            .into_iter()
            .flatten()
            .filter_map(JsonValue::as_object)
        {
            let Some(effect_id) = json_u32(eff_obj, "effect") else {
                continue;
            };
            let coverage_lines =
                self.entity_coverage("passive", id_str, &format!("variant:{effect_id}"))?;
            let (coverage_status, coverage_counts) = summarize_coverage(&coverage_lines);
            out.push(NodeVariantInfo {
                effect_id,
                granted_skill_name: eff_obj
                    .get("grantedSkill")
                    .and_then(JsonValue::as_object)
                    .and_then(|gs| json_string(gs, "typeLine")),
                stats: extract_passive_clean_stats(eff_obj),
                coverage_status,
                coverage_counts,
                coverage_lines,
            });
        }
        out.sort_by_key(|v| v.effect_id);
        Ok(out)
    }
}

fn build_query_hit(row: EntityRow, score: f64, coverage_lines: Vec<CoverageLine>) -> QueryHit {
    let (coverage_status, coverage_counts) = summarize_coverage(&coverage_lines);
    QueryHit {
        tags: extract_entity_tags(&row.kind, &row.scope, &row.json),
        stats: extract_entity_stats(&row.kind, &row.json),
        metadata: build_entity_metadata(&row.kind, &row.json),
        kind: row.kind,
        id: row.id,
        name: row.name,
        scope: row.scope,
        score: round_score(score),
        coverage_status,
        coverage_counts,
        coverage_lines,
    }
}

fn round_score(score: f64) -> f64 {
    if score.is_finite() {
        (score * 1000.0).round() / 1000.0
    } else {
        0.0
    }
}

pub(crate) fn json_bool(obj: &JsonMap<String, JsonValue>, key: &str) -> bool {
    obj.get(key).and_then(JsonValue::as_bool).unwrap_or(false)
}

pub(crate) fn json_str<'a>(obj: &'a JsonMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    obj.get(key)
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
}

fn json_string(obj: &JsonMap<String, JsonValue>, key: &str) -> Option<String> {
    json_str(obj, key).map(ToString::to_string)
}

/// Reads a node ID that GGG and PoB2 exports write either as a number or as a numeric string.
pub(crate) fn value_as_u32(value: &JsonValue) -> Option<u32> {
    match value {
        JsonValue::Number(n) => n.as_u64().and_then(|v| u32::try_from(v).ok()),
        JsonValue::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn json_u32(obj: &JsonMap<String, JsonValue>, key: &str) -> Option<u32> {
    obj.get(key)
        .and_then(JsonValue::as_u64)
        .and_then(|v| u32::try_from(v).ok())
}

fn json_i64(obj: &JsonMap<String, JsonValue>, key: &str) -> Option<i64> {
    obj.get(key).and_then(JsonValue::as_i64)
}

pub(crate) fn json_str_vec(obj: &JsonMap<String, JsonValue>, key: &str) -> Vec<String> {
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

pub(crate) fn classify_passive_kind(obj: &JsonMap<String, JsonValue>) -> &'static str {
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

fn row_passive_kind(row: &EntityRow) -> &'static str {
    row.json.as_object().map_or("small", classify_passive_kind)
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
    let node_asc_cls = obj.and_then(resolve_ascendancy_class);

    if let Some(req_asc) = class_scope.ascendancy_id.as_deref() {
        if effective.scope.eq_ignore_ascii_case(req_asc)
            || effective
                .scope
                .eq_ignore_ascii_case(&class_scope.class_name)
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
    } else if effective
        .scope
        .eq_ignore_ascii_case(&class_scope.class_name)
    {
        0
    } else if node_asc.is_none()
        || node_asc_cls.is_some_and(|c| c.eq_ignore_ascii_case(&class_scope.class_name))
    {
        1
    } else {
        3
    }
}

pub(crate) fn extract_passive_clean_stats(obj: &JsonMap<String, JsonValue>) -> Vec<String> {
    let clean = json_str_vec(obj, "clean_stats");
    if !clean.is_empty() {
        return clean;
    }
    json_str_vec(obj, "stats")
        .into_iter()
        .map(|s| clean_skilltree_stat_text(&s))
        .collect()
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;
