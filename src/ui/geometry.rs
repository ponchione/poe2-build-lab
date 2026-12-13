use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result, bail};
use axum::body::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::config::WorkspacePaths;
use crate::db::{CoverageStatusCounts, IndexDb, skilltree_data_path};
use crate::tree::{AscendancyTreeInfo, ClassTreeInfo, PassiveGraph, PassiveNode};

use super::server::http_cache::{content_weak_etag, gzip_fast};
use super::tree_assets::{TreeBackgrounds, TreeDecoration, TreeVisualCatalog};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeBounds {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeometryVariantEffect {
    pub effect_id: u32,
    pub name: String,
    pub stats: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeometryNode {
    pub id: u32,
    pub string_id: String,
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub kind: String,
    pub ascendancy_id: Option<String>,
    pub stats: Vec<String>,
    pub unlock_constraints: Vec<JsonValue>,
    pub anoint_recipe: Vec<String>,
    pub coverage: String,
    pub variant_effects: Vec<GeometryVariantEffect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_blighted: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_oracle: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeometryEdge {
    pub from: u32,
    pub to: u32,
    pub orbit: i32,
    pub orbit_x: Option<f64>,
    pub orbit_y: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeGeometryResponse {
    pub tree_version: String,
    pub class: String,
    pub ascendancy: String,
    pub class_start_node_id: u32,
    pub ascendancy_start_node_id: Option<u32>,
    pub bounds: TreeBounds,
    pub nodes: Vec<GeometryNode>,
    pub edges: Vec<GeometryEdge>,
    #[serde(default)]
    pub backgrounds: TreeBackgrounds,
    #[serde(default)]
    pub decorations: Vec<TreeDecoration>,
}

#[derive(Clone)]
struct CachedGeometryEntry {
    response: Arc<TreeGeometryResponse>,
    encoded: Option<(Bytes, Bytes, String)>,
}

/// Cached extractor turning `vendor/poe2-skilltree-export/data.json` + [`PassiveGraph`] +
/// `data/poe2.db` into §6.13 `/api/tree/geometry` payloads with per-`(class, ascendancy)` caching.
pub struct TreeGeometryCache {
    tree_version: String,
    edges: Vec<GeometryEdge>,
    visuals: TreeVisualCatalog,
    coverage_by_node_scope: HashMap<(u32, String), String>,
    recipes_by_node: HashMap<u32, Vec<String>>,
    cache: RwLock<HashMap<(String, String), CachedGeometryEntry>>,
}

impl TreeGeometryCache {
    /// Load static connection arc metadata from `data.json` and coverage + anoint recipes from
    /// `data/poe2.db`, precomputing the 5,695 cleaned undirected edges from `graph`.
    pub fn load(paths: &WorkspacePaths, graph: &PassiveGraph, db: &IndexDb) -> Result<Self> {
        let data_path = skilltree_data_path(paths);
        let bytes = fs::read(&data_path)
            .with_context(|| format!("failed to read passive tree data {}", data_path.display()))?;
        Self::load_from_data_json_bytes(&bytes, graph, db)
            .with_context(|| format!("failed to parse passive tree data {}", data_path.display()))
    }

    /// Build [`TreeGeometryCache`] from already-loaded `data.json` bytes to avoid reading and
    /// parsing the 5 MB file multiple times during server startup.
    pub fn load_from_data_json_bytes(
        data_json_bytes: &[u8],
        graph: &PassiveGraph,
        db: &IndexDb,
    ) -> Result<Self> {
        let visuals = TreeVisualCatalog::from_data_json_bytes(data_json_bytes, graph)?;

        let mut edges = Vec::with_capacity(graph.edge_count());
        for &(from, to) in graph.edges() {
            let (orbit, orbit_x, orbit_y) = visuals
                .connections_by_pair
                .get(&(from.min(to), from.max(to)))
                .map_or((0, None, None), |c| (c.orbit, c.orbit_x, c.orbit_y));
            edges.push(GeometryEdge {
                from,
                to,
                orbit,
                orbit_x,
                orbit_y,
            });
        }

        let tree_version = db
            .read_meta()?
            .get("tree_version")
            .cloned()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "1_0".to_string());

        let coverage_by_node_scope = load_passive_coverage_map(db)?;
        let recipes_by_node = load_passive_recipes_map(db)?;

        Ok(Self {
            tree_version,
            edges,
            visuals,
            coverage_by_node_scope,
            recipes_by_node,
            cache: RwLock::new(HashMap::new()),
        })
    }

    /// Resolve and cache the full 5,422-node geometry payload for `(class_name, ascendancy)`.
    /// Accepts ascendancy internal IDs (e.g. `"Witch2"`, `"Shadow2"`) or display names
    /// (e.g. `"Blood Mage"`, `"Infiltrator"`), or empty/`None` for base class.
    pub fn get_or_build(
        &self,
        graph: &PassiveGraph,
        class_name: &str,
        ascendancy: Option<&str>,
    ) -> Result<Arc<TreeGeometryResponse>> {
        let (cls, asc_info) = resolve_class_and_asc(graph, class_name, ascendancy)?;
        let asc_id_str = asc_info.map_or("", |a| a.id.as_str());
        let cache_key = (cls.name.clone(), asc_id_str.to_string());
        if let Ok(guard) = self.cache.read()
            && let Some(cached) = guard.get(&cache_key)
        {
            return Ok(Arc::clone(&cached.response));
        }

        let built = Arc::new(self.build_response(graph, cls, asc_info, asc_id_str));
        if let Ok(mut guard) = self.cache.write() {
            guard
                .entry(cache_key)
                .or_insert_with(|| CachedGeometryEntry {
                    response: Arc::clone(&built),
                    encoded: None,
                });
        }
        Ok(built)
    }

    /// Resolve and cache the geometry payload along with pre-serialized raw JSON, gzip JSON, and
    /// weak ETag bytes for zero-recompression `/api/tree/geometry` responses.
    pub fn get_or_build_encoded(
        &self,
        graph: &PassiveGraph,
        class_name: &str,
        ascendancy: Option<&str>,
    ) -> Result<(Arc<TreeGeometryResponse>, Bytes, Bytes, String)> {
        let (cls, asc_info) = resolve_class_and_asc(graph, class_name, ascendancy)?;
        let asc_id_str = asc_info.map_or("", |a| a.id.as_str());
        let cache_key = (cls.name.clone(), asc_id_str.to_string());
        if let Ok(guard) = self.cache.read()
            && let Some(entry) = guard.get(&cache_key)
            && let Some((ref raw, ref gz, ref etag)) = entry.encoded
        {
            return Ok((
                Arc::clone(&entry.response),
                raw.clone(),
                gz.clone(),
                etag.clone(),
            ));
        }

        let response = self.get_or_build(
            graph,
            &cls.name,
            (!asc_id_str.is_empty()).then_some(asc_id_str),
        )?;
        let raw_vec = serde_json::to_vec(response.as_ref())
            .context("failed to serialize tree geometry response")?;
        let etag = content_weak_etag(&raw_vec);
        let gz = gzip_fast(&raw_vec).context("failed to gzip tree geometry response")?;
        let raw = Bytes::from(raw_vec);
        if let Ok(mut guard) = self.cache.write() {
            guard.insert(
                cache_key,
                CachedGeometryEntry {
                    response: Arc::clone(&response),
                    encoded: Some((raw.clone(), gz.clone(), etag.clone())),
                },
            );
        }
        Ok((response, raw, gz, etag))
    }

    fn build_response(
        &self,
        graph: &PassiveGraph,
        cls: &ClassTreeInfo,
        asc_info: Option<&AscendancyTreeInfo>,
        asc_id_str: &str,
    ) -> TreeGeometryResponse {
        let asc_opt = (!asc_id_str.is_empty()).then_some(asc_id_str);
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;

        let mut nodes = Vec::with_capacity(graph.node_count());
        for (&nid, base_node) in graph.nodes() {
            let class_ov = cls.override_pairs.get(&nid).copied();
            let asc_ov = asc_info.and_then(|a| a.override_pairs.get(&nid).copied());
            let resolved_cow = if class_ov.is_some() || asc_ov.is_some() {
                graph
                    .resolve_node(nid, Some(&cls.name), asc_opt)
                    .unwrap_or(Cow::Borrowed(base_node))
            } else {
                Cow::Borrowed(base_node)
            };
            let node = resolved_cow.as_ref();
            let (x, y) = (node.x.unwrap_or(0.0), node.y.unwrap_or(0.0));
            if x.is_finite() && y.is_finite() {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
            let variant_effects = node
                .variant_effects
                .iter()
                .map(|eff| GeometryVariantEffect {
                    effect_id: eff.effect_id,
                    name: eff.name.clone(),
                    stats: eff.stats.clone(),
                    icon: self.visuals.override_icons.get(&eff.effect_id).cloned(),
                })
                .collect();
            nodes.push(GeometryNode {
                id: nid,
                string_id: node.string_id.clone(),
                name: node.name.clone(),
                x,
                y,
                kind: classify_geometry_node_kind(node).to_string(),
                ascendancy_id: node.ascendancy_id.clone(),
                stats: node.stats.clone(),
                unlock_constraints: build_unlock_constraints_json(node),
                anoint_recipe: self
                    .recipes_by_node
                    .get(&nid)
                    .cloned()
                    .unwrap_or_else(|| node.recipe.clone()),
                coverage: self.resolve_node_coverage(
                    nid,
                    &cls.name,
                    asc_opt,
                    class_ov.is_some(),
                    asc_ov.is_some(),
                ),
                variant_effects,
                icon: self.visuals.resolve_node_icon(nid, class_ov, asc_ov),
                group_id: self.visuals.node_groups.get(&nid).copied(),
                is_blighted: node.is_blighted,
                is_oracle: node.unlock_constraint_ascendancy.as_deref() == Some("Druid1"),
            });
        }

        let (min_x, min_y, max_x, max_y) =
            if min_x.is_finite() && min_y.is_finite() && max_x.is_finite() && max_y.is_finite() {
                (min_x, min_y, max_x, max_y)
            } else {
                (-1000.0, -1000.0, 1000.0, 1000.0)
            };
        let bounds = TreeBounds {
            min_x,
            min_y,
            max_x,
            max_y,
        };

        TreeGeometryResponse {
            tree_version: self.tree_version.clone(),
            class: cls.name.clone(),
            ascendancy: asc_id_str.to_string(),
            class_start_node_id: cls.start_node_id,
            ascendancy_start_node_id: asc_info.map(|a| a.start_node_id),
            bounds,
            nodes,
            edges: self.edges.clone(),
            backgrounds: self.visuals.build_backgrounds(&cls.name, asc_opt),
            decorations: self.visuals.decorations.clone(),
        }
    }

    fn resolve_node_coverage(
        &self,
        node_id: u32,
        class_name: &str,
        asc_id: Option<&str>,
        has_class_override: bool,
        has_asc_override: bool,
    ) -> String {
        if has_asc_override
            && let Some(aid) = asc_id
            && let Some(status) = self.coverage_by_node_scope.get(&(node_id, aid.to_string()))
        {
            return status.clone();
        }
        if has_class_override
            && let Some(status) = self
                .coverage_by_node_scope
                .get(&(node_id, class_name.to_string()))
        {
            return status.clone();
        }
        self.coverage_by_node_scope
            .get(&(node_id, String::new()))
            .cloned()
            .unwrap_or_else(|| "full".to_string())
    }
}

/// Maps a [`PassiveNode`] to its §6.13 geometry `kind` string.
/// Priority puts specialized structural kinds (`class_start`, `asc_start`, `keystone`, `jewel`,
/// `variant`, `choice`, `choice_option`, `attribute`) ahead of `notable`/`small` because
/// variant/choice nodes and ascendancy jewel sockets (e.g. `Crystalline Phylactery`) also carry
/// `isNotable = true`.
pub fn classify_geometry_node_kind(node: &PassiveNode) -> &'static str {
    match () {
        _ if node.is_class_start() => "class_start",
        _ if node.is_ascendancy_start => "asc_start",
        _ if node.is_keystone => "keystone",
        _ if node.is_jewel_socket => "jewel",
        _ if node.is_multiple_choice_variant => "variant",
        _ if node.is_multiple_choice => "choice",
        _ if node.is_multiple_choice_option => "choice_option",
        _ if node.is_generic_attribute => "attribute",
        _ if node.is_notable => "notable",
        _ => "small",
    }
}

fn build_unlock_constraints_json(node: &PassiveNode) -> Vec<JsonValue> {
    let mut out: Vec<JsonValue> = node
        .unlock_constraint_nodes
        .iter()
        .map(|&nid| JsonValue::from(nid))
        .collect();
    if out.is_empty() {
        if let Some(vr) = node.variant_requirement {
            out.push(JsonValue::String(format!(
                "Requires variant #{} on node #{}",
                vr.effect_id, vr.parent_node_id
            )));
        } else if let Some(ref aid) = node.unlock_constraint_ascendancy {
            out.push(JsonValue::String(format!("Requires ascendancy: {aid}")));
        }
    }
    out
}

fn load_passive_coverage_map(db: &IndexDb) -> Result<HashMap<(u32, String), String>> {
    let mut stmt = db
        .connection()
        .prepare("SELECT id, scope, status FROM coverage WHERE kind = 'passive'")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;

    let mut counts: HashMap<(u32, String), CoverageStatusCounts> = HashMap::new();
    for row in rows {
        let (id_str, scope, status) = row?;
        let Ok(nid) = id_str.parse::<u32>() else {
            continue;
        };
        let entry = counts.entry((nid, scope)).or_default();
        match status.as_str() {
            "full" => entry.full += 1,
            "partial" => entry.partial += 1,
            "none" => entry.none += 1,
            _ => {}
        }
    }

    Ok(counts
        .into_iter()
        .map(|(key, c)| {
            let overall = if c.total() == 0 || (c.partial == 0 && c.none == 0) {
                "full"
            } else if c.full == 0 && c.partial == 0 {
                "none"
            } else {
                "partial"
            };
            (key, overall.to_string())
        })
        .collect())
}

fn resolve_class_and_asc<'a>(
    graph: &'a PassiveGraph,
    class_name: &str,
    ascendancy: Option<&str>,
) -> Result<(&'a ClassTreeInfo, Option<&'a AscendancyTreeInfo>)> {
    let cls = graph
        .class(class_name.trim())
        .ok_or_else(|| anyhow::anyhow!("unknown or unplayable class '{}'", class_name.trim()))?;
    let asc_info = match ascendancy.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw_asc) => {
            let info = graph
                .ascendancy(raw_asc)
                .or_else(|| graph.ascendancy_by_name(raw_asc))
                .ok_or_else(|| anyhow::anyhow!("unknown ascendancy '{raw_asc}'"))?;
            if info.class_name != cls.name {
                bail!(
                    "ascendancy '{}' ({}) belongs to class '{}', not '{}'",
                    info.id,
                    info.name,
                    info.class_name,
                    cls.name
                );
            }
            Some(info)
        }
        None => None,
    };
    Ok((cls, asc_info))
}

fn load_passive_recipes_map(db: &IndexDb) -> Result<HashMap<u32, Vec<String>>> {
    let mut stmt = db.connection().prepare(
        "SELECT id, json_extract(json, '$.recipe') FROM entities WHERE kind = 'passive' AND scope = '' AND json_extract(json, '$.recipe') IS NOT NULL AND json_extract(json, '$.recipe') != '[]'",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = HashMap::new();
    for row in rows {
        let (id_str, recipe_json) = row?;
        let Ok(nid) = id_str.parse::<u32>() else {
            continue;
        };
        if let Ok(recipe) = serde_json::from_str::<Vec<String>>(&recipe_json)
            && !recipe.is_empty()
        {
            out.insert(nid, recipe);
        }
    }
    Ok(out)
}
