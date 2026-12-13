use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::config::WorkspacePaths;
use crate::db::{CoverageStatusCounts, IndexDb, skilltree_data_path};
use crate::tree::{PassiveGraph, PassiveNode};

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
}

#[derive(Debug, Clone)]
struct RawEdgeConnection {
    orbit: i32,
    orbit_x: Option<f64>,
    orbit_y: Option<f64>,
}

/// Cached extractor turning `vendor/poe2-skilltree-export/data.json` + [`PassiveGraph`] +
/// `data/poe2.db` into §6.13 `/api/tree/geometry` payloads with per-`(class, ascendancy)` caching.
pub struct TreeGeometryCache {
    tree_version: String,
    edges: Vec<GeometryEdge>,
    coverage_by_node_scope: HashMap<(u32, String), String>,
    recipes_by_node: HashMap<u32, Vec<String>>,
    cache: RwLock<HashMap<(String, String), Arc<TreeGeometryResponse>>>,
}

impl TreeGeometryCache {
    /// Load static connection arc metadata from `data.json` and coverage + anoint recipes from
    /// `data/poe2.db`, precomputing the 5,695 cleaned undirected edges from `graph`.
    pub fn load(paths: &WorkspacePaths, graph: &PassiveGraph, db: &IndexDb) -> Result<Self> {
        let data_path = skilltree_data_path(paths);
        let bytes = fs::read(&data_path)
            .with_context(|| format!("failed to read passive tree data {}", data_path.display()))?;
        let raw: RawGeometryExport = serde_json::from_slice(&bytes)
            .with_context(|| format!("failed to parse passive tree data {}", data_path.display()))?;

        let mut conn_by_pair: HashMap<(u32, u32), RawEdgeConnection> = HashMap::new();
        for (key, node) in &raw.nodes {
            if key == "root" || node.id.is_none() || node.is_mastery {
                continue;
            }
            let Ok(from_id) = key.parse::<u32>() else {
                continue;
            };
            if graph.node(from_id).is_none() {
                continue;
            }
            for conn in &node.connections {
                let Some(to_id) = conn.to.as_u32() else {
                    continue;
                };
                if to_id == from_id || graph.node(to_id).is_none_or(|n| n.is_mastery) {
                    continue;
                }
                let pair = (from_id.min(to_id), from_id.max(to_id));
                let parsed = RawEdgeConnection {
                    orbit: conn.orbit.unwrap_or(0),
                    orbit_x: conn.orbit_x,
                    orbit_y: conn.orbit_y,
                };
                // Prefer entries carrying explicit orbit center coordinates if duplicates ever exist.
                match conn_by_pair.get(&pair) {
                    Some(existing) if existing.orbit_x.is_some() && parsed.orbit_x.is_none() => {}
                    _ => {
                        conn_by_pair.insert(pair, parsed);
                    }
                }
            }
        }

        let mut edges = Vec::with_capacity(graph.edge_count());
        for &(from, to) in graph.edges() {
            let pair = (from.min(to), from.max(to));
            if let Some(conn) = conn_by_pair.get(&pair) {
                edges.push(GeometryEdge {
                    from,
                    to,
                    orbit: conn.orbit,
                    orbit_x: conn.orbit_x,
                    orbit_y: conn.orbit_y,
                });
            } else {
                edges.push(GeometryEdge {
                    from,
                    to,
                    orbit: 0,
                    orbit_x: None,
                    orbit_y: None,
                });
            }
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

        let asc_id_str = asc_info.map(|a| a.id.as_str()).unwrap_or("");
        let cache_key = (cls.name.clone(), asc_id_str.to_string());

        if let Ok(guard) = self.cache.read()
            && let Some(cached) = guard.get(&cache_key)
        {
            return Ok(Arc::clone(cached));
        }

        let asc_opt = (!asc_id_str.is_empty()).then_some(asc_id_str);
        let applied_graph = graph.apply_overrides(&cls.name, asc_opt)?;

        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;

        let mut nodes = Vec::with_capacity(applied_graph.node_count());
        for (&nid, node) in applied_graph.nodes() {
            let x = node.x.unwrap_or(0.0);
            let y = node.y.unwrap_or(0.0);
            if x.is_finite() && y.is_finite() {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }

            let kind = classify_geometry_node_kind(node).to_string();
            let coverage = self.resolve_node_coverage(
                nid,
                &cls.name,
                asc_info.map(|a| a.id.as_str()),
                cls.override_pairs.contains_key(&nid),
                asc_info.is_some_and(|a| a.override_pairs.contains_key(&nid)),
            );
            let anoint_recipe = self
                .recipes_by_node
                .get(&nid)
                .cloned()
                .unwrap_or_else(|| node.recipe.clone());
            let unlock_constraints = build_unlock_constraints_json(node);
            let variant_effects = node
                .variant_effects
                .iter()
                .map(|eff| GeometryVariantEffect {
                    effect_id: eff.effect_id,
                    name: eff.name.clone(),
                    stats: eff.stats.clone(),
                })
                .collect();

            nodes.push(GeometryNode {
                id: nid,
                string_id: node.string_id.clone(),
                name: node.name.clone(),
                x,
                y,
                kind,
                ascendancy_id: node.ascendancy_id.clone(),
                stats: node.stats.clone(),
                unlock_constraints,
                anoint_recipe,
                coverage,
                variant_effects,
            });
        }

        let bounds = if min_x.is_finite() && min_y.is_finite() && max_x.is_finite() && max_y.is_finite() {
            TreeBounds {
                min_x,
                min_y,
                max_x,
                max_y,
            }
        } else {
            TreeBounds {
                min_x: -1000.0,
                min_y: -1000.0,
                max_x: 1000.0,
                max_y: 1000.0,
            }
        };

        let built = Arc::new(TreeGeometryResponse {
            tree_version: self.tree_version.clone(),
            class: cls.name.clone(),
            ascendancy: asc_id_str.to_string(),
            class_start_node_id: cls.start_node_id,
            ascendancy_start_node_id: asc_info.map(|a| a.start_node_id),
            bounds,
            nodes,
            edges: self.edges.clone(),
        });

        if let Ok(mut guard) = self.cache.write() {
            guard.insert(cache_key, Arc::clone(&built));
        }

        Ok(built)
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
    if node.is_class_start() {
        "class_start"
    } else if node.is_ascendancy_start {
        "asc_start"
    } else if node.is_keystone {
        "keystone"
    } else if node.is_jewel_socket {
        "jewel"
    } else if node.is_multiple_choice_variant {
        "variant"
    } else if node.is_multiple_choice {
        "choice"
    } else if node.is_multiple_choice_option {
        "choice_option"
    } else if node.is_generic_attribute {
        "attribute"
    } else if node.is_notable {
        "notable"
    } else {
        "small"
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

    let mut out = HashMap::with_capacity(counts.len());
    for (key, c) in counts {
        let overall = if c.total() == 0 || (c.partial == 0 && c.none == 0) {
            "full"
        } else if c.full == 0 && c.partial == 0 {
            "none"
        } else {
            "partial"
        };
        out.insert(key, overall.to_string());
    }
    Ok(out)
}

fn load_passive_recipes_map(db: &IndexDb) -> Result<HashMap<u32, Vec<String>>> {
    let mut stmt = db.connection().prepare(
        "SELECT id, json FROM entities WHERE kind = 'passive' AND scope = ''",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = HashMap::new();
    for row in rows {
        let (id_str, json_str) = row?;
        let Ok(nid) = id_str.parse::<u32>() else {
            continue;
        };
        if let Ok(val) = serde_json::from_str::<JsonValue>(&json_str)
            && let Some(arr) = val.get("recipe").and_then(JsonValue::as_array)
            && !arr.is_empty()
        {
            let recipe: Vec<String> = arr
                .iter()
                .filter_map(JsonValue::as_str)
                .map(ToString::to_string)
                .collect();
            if !recipe.is_empty() {
                out.insert(nid, recipe);
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Minimal `data.json` deserialization for `connections`
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct RawGeometryExport {
    nodes: BTreeMap<String, RawGeometryNode>,
}

#[derive(Debug, Deserialize)]
struct RawGeometryNode {
    #[serde(default)]
    id: Option<JsonValue>,
    #[serde(default, rename = "isMastery")]
    is_mastery: bool,
    #[serde(default)]
    connections: Vec<RawConnectionEntry>,
}

#[derive(Debug, Deserialize)]
struct RawConnectionEntry {
    to: RawNodeId,
    #[serde(default)]
    orbit: Option<i32>,
    #[serde(default, rename = "orbitX")]
    orbit_x: Option<f64>,
    #[serde(default, rename = "orbitY")]
    orbit_y: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawNodeId {
    Str(String),
    Num(u32),
}

impl RawNodeId {
    fn as_u32(&self) -> Option<u32> {
        match self {
            Self::Str(s) => s.parse().ok(),
            Self::Num(n) => Some(*n),
        }
    }
}
