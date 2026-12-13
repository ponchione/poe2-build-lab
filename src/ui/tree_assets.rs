use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::config::WorkspacePaths;
use crate::tree::PassiveGraph;

/// Core WebP/JSON sprite atlases required to render the official PoE 2 passive skill tree.
pub const CORE_TREE_ATLASES: &[&str] = &[
    "background",
    "group-background",
    "frame",
    "skills",
    "skills-disabled",
    "mastery-effect-active",
    "mastery-effect-disabled",
    "jewel",
];

/// Center wheel and class portrait backdrop descriptor in passive tree world coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CenterBackgroundPlate {
    pub atlas: String,
    pub frame_key: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub wheel_width: f64,
    pub wheel_height: f64,
}

/// Circular ascendancy portrait plate positioned behind an ascendancy skill cluster.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AscendancyBackgroundPlate {
    pub class_name: String,
    pub ascendancy_id: String,
    pub ascendancy_name: String,
    pub atlas: String,
    pub frame_key: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_by: Option<String>,
}

/// Complete background artwork metadata emitted on `/api/tree/geometry`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TreeBackgrounds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center: Option<CenterBackgroundPlate>,
    #[serde(default)]
    pub ascendancies: Vec<AscendancyBackgroundPlate>,
}

/// Non-allocatable center-cluster medallion artwork (`isMastery` decoration in `data.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeDecoration {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<u32>,
    pub image: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlock_ascendancy: Option<String>,
}

/// Base64-inlined sprite manifests and WebP data URIs embedded inside `--export-html`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OfflineTreeAssets {
    pub manifests: BTreeMap<String, JsonValue>,
    pub images: BTreeMap<String, String>,
}

/// Parsed connection metadata extracted from `vendor/poe2-skilltree-export/data.json`.
#[derive(Debug, Clone)]
pub(crate) struct RawEdgeConnection {
    pub orbit: i32,
    pub orbit_x: Option<f64>,
    pub orbit_y: Option<f64>,
}

/// Parsed visual metadata extracted from `data.json` for fast per-`(class, ascendancy)` lookup.
#[derive(Debug, Clone, Default)]
pub(crate) struct TreeVisualCatalog {
    pub connections_by_pair: HashMap<(u32, u32), RawEdgeConnection>,
    pub node_icons: HashMap<u32, String>,
    pub node_groups: HashMap<u32, u32>,
    pub override_icons: HashMap<u32, String>,
    pub decorations: Vec<TreeDecoration>,
    pub ascendancy_plates: Vec<AscendancyBackgroundPlate>,
    pub class_atlases: HashMap<String, String>,
}

impl TreeVisualCatalog {
    /// Parse connections, node/override icons, cluster medallions, and background plates from
    /// `vendor/poe2-skilltree-export/data.json`.
    pub(crate) fn load_from_data_json(path: &Path, graph: &PassiveGraph) -> Result<Self> {
        let bytes = fs::read(path)
            .with_context(|| format!("failed to read passive tree data {}", path.display()))?;
        let raw: RawSkilltreeExport = serde_json::from_slice(&bytes)
            .with_context(|| format!("failed to parse passive tree data {}", path.display()))?;

        let mut connections_by_pair: HashMap<(u32, u32), RawEdgeConnection> = HashMap::new();
        let mut node_icons = HashMap::new();
        let mut node_groups = HashMap::new();
        let mut decorations = Vec::new();

        for (key, node) in &raw.nodes {
            let Ok(nid) = key.parse::<u32>() else {
                continue;
            };
            if key == "root" || node.id.is_none() {
                continue;
            }
            if node.is_mastery {
                decorations.extend(parse_decoration(nid, node));
                continue;
            }
            if graph.node(nid).is_none() {
                continue;
            }
            if let Some(icon) = node.icon.as_deref().filter(|s| !s.is_empty()) {
                node_icons.insert(nid, icon.to_string());
            }
            if let Some(group) = node.group {
                node_groups.insert(nid, group);
            }
            for conn in &node.connections {
                let Some(to_id) = conn.to.as_u32() else {
                    continue;
                };
                if to_id == nid || graph.node(to_id).is_none_or(|n| n.is_mastery) {
                    continue;
                }
                let pair = (nid.min(to_id), nid.max(to_id));
                let parsed = RawEdgeConnection {
                    orbit: conn.orbit.unwrap_or(0),
                    orbit_x: conn.orbit_x,
                    orbit_y: conn.orbit_y,
                };
                if !matches!(connections_by_pair.get(&pair), Some(e) if e.orbit_x.is_some() && parsed.orbit_x.is_none())
                {
                    connections_by_pair.insert(pair, parsed);
                }
            }
        }
        decorations.sort_by_key(|d| d.id);

        let override_icons = raw
            .skill_overrides
            .iter()
            .filter_map(|(k, ov)| {
                Some((
                    k.parse::<u32>().ok()?,
                    ov.icon.as_deref().filter(|s| !s.is_empty())?.to_string(),
                ))
            })
            .collect();

        let (class_atlases, ascendancy_plates) =
            build_class_and_ascendancy_plates(&raw.classes, graph);
        Ok(Self {
            connections_by_pair,
            node_icons,
            node_groups,
            override_icons,
            decorations,
            ascendancy_plates,
            class_atlases,
        })
    }

    /// Resolve a node's icon path after applying class and ascendancy `overridePairs`.
    pub(crate) fn resolve_node_icon(
        &self,
        node_id: u32,
        class_override: Option<u32>,
        asc_override: Option<u32>,
    ) -> Option<String> {
        asc_override
            .and_then(|id| self.override_icons.get(&id))
            .or_else(|| class_override.and_then(|id| self.override_icons.get(&id)))
            .or_else(|| self.node_icons.get(&node_id))
            .cloned()
    }

    /// Build the background plate layout for `(class_name, ascendancy_id)`.
    pub(crate) fn build_backgrounds(
        &self,
        class_name: &str,
        ascendancy_id: Option<&str>,
    ) -> TreeBackgrounds {
        let center = self.class_atlases.get(class_name).map(|atlas| {
            let frame_key = ascendancy_id
                .and_then(|aid| {
                    self.ascendancy_plates
                        .iter()
                        .find(|p| p.class_name == class_name && p.ascendancy_id == aid)
                        .map(|p| p.frame_key.clone())
                })
                .unwrap_or_else(|| format!("class{class_name}:Class0"));
            CenterBackgroundPlate {
                atlas: atlas.clone(),
                frame_key,
                x: 0.0,
                y: 0.0,
                width: 1500.0,
                height: 1500.0,
                wheel_width: 2000.0,
                wheel_height: 2000.0,
            }
        });

        TreeBackgrounds {
            center,
            ascendancies: self.ascendancy_plates.clone(),
        }
    }
}

/// Load and base64-encode core sprite atlases plus class background atlases for `--export-html`.
pub fn load_offline_tree_assets(
    paths: &WorkspacePaths,
    class_names: &[&str],
) -> Result<Option<OfflineTreeAssets>> {
    let assets_dir = paths.skilltree_dir().join("assets");
    if !assets_dir.is_dir() {
        return Ok(None);
    }

    let mut atlas_names: BTreeSet<String> =
        CORE_TREE_ATLASES.iter().map(|s| (*s).to_string()).collect();
    for cls in class_names {
        let slug = cls.trim().to_ascii_lowercase();
        if !slug.is_empty() {
            atlas_names.insert(format!("background-{slug}"));
        }
    }

    let mut manifests = BTreeMap::new();
    let mut images = BTreeMap::new();
    for name in atlas_names {
        let json_path = assets_dir.join(format!("{name}.json"));
        let webp_path = assets_dir.join(format!("{name}.webp"));
        if !json_path.is_file() || !webp_path.is_file() {
            continue;
        }
        let manifest: JsonValue =
            serde_json::from_slice(&fs::read(&json_path).with_context(|| {
                format!("failed to read atlas manifest {}", json_path.display())
            })?)
            .with_context(|| format!("failed to parse atlas manifest {}", json_path.display()))?;
        let webp_bytes = fs::read(&webp_path)
            .with_context(|| format!("failed to read atlas image {}", webp_path.display()))?;
        manifests.insert(name.clone(), manifest);
        images.insert(
            name,
            format!(
                "data:image/webp;base64,{}",
                BASE64_STANDARD.encode(&webp_bytes)
            ),
        );
    }

    if manifests.is_empty() || images.is_empty() {
        return Ok(None);
    }
    Ok(Some(OfflineTreeAssets { manifests, images }))
}

fn parse_decoration(nid: u32, node: &RawGeometryNode) -> Option<TreeDecoration> {
    let (x, y) = (node.x?, node.y?);
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let image = node
        .active_effect_image
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| node.icon.as_deref().filter(|s| !s.is_empty()))?;
    let unlock_ascendancy = node
        .unlock_constraint
        .as_ref()
        .and_then(|c| c.ascendancy.clone())
        .filter(|s| !s.is_empty());
    Some(TreeDecoration {
        id: nid,
        x,
        y,
        group_id: node.group,
        image: image.to_string(),
        unlock_ascendancy,
    })
}

fn build_class_and_ascendancy_plates(
    classes: &[RawClassEntry],
    graph: &PassiveGraph,
) -> (HashMap<String, String>, Vec<AscendancyBackgroundPlate>) {
    let mut class_atlases = HashMap::new();
    let mut plates = Vec::new();
    for cls in classes {
        if cls.ascendancies.is_empty() {
            continue;
        }
        let atlas = format!("background-{}", cls.name.to_ascii_lowercase());
        class_atlases.insert(cls.name.clone(), atlas.clone());

        let mut start_to_base = HashMap::new();
        let mut class_plates = Vec::new();
        for (idx, asc) in cls.ascendancies.iter().enumerate() {
            let Some(asc_name) = asc.name.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some(asc_info) = graph.ascendancy(&asc.id) else {
                continue;
            };
            let Some((sx, sy)) = graph
                .node(asc_info.start_node_id)
                .and_then(|n| n.x.zip(n.y))
            else {
                continue;
            };
            let replaces = if !asc_info.override_pairs.is_empty() {
                start_to_base.get(&asc_info.start_node_id).cloned()
            } else {
                start_to_base.insert(asc_info.start_node_id, asc.id.clone());
                None
            };
            class_plates.push(AscendancyBackgroundPlate {
                class_name: cls.name.clone(),
                ascendancy_id: asc.id.clone(),
                ascendancy_name: asc_name.to_string(),
                atlas: atlas.clone(),
                frame_key: format!("class{}:Class{}", cls.name, idx + 1),
                x: sx + asc.offset_x.unwrap_or(0.0),
                y: sy + asc.offset_y.unwrap_or(0.0),
                width: 1500.0,
                height: 1500.0,
                replaces,
                replaced_by: None,
            });
        }
        let replacements: HashMap<String, String> = class_plates
            .iter()
            .filter_map(|p| p.replaces.clone().map(|b| (b, p.ascendancy_id.clone())))
            .collect();
        for mut plate in class_plates {
            plate.replaced_by = replacements.get(&plate.ascendancy_id).cloned();
            plates.push(plate);
        }
    }
    (class_atlases, plates)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawSkilltreeExport {
    classes: Vec<RawClassEntry>,
    nodes: BTreeMap<String, RawGeometryNode>,
    skill_overrides: BTreeMap<String, RawSkillOverride>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawClassEntry {
    name: String,
    ascendancies: Vec<RawAscendancyEntry>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawAscendancyEntry {
    id: String,
    name: Option<String>,
    offset_x: Option<f64>,
    offset_y: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawSkillOverride {
    icon: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawUnlockConstraint {
    ascendancy: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawGeometryNode {
    id: Option<JsonValue>,
    is_mastery: bool,
    icon: Option<String>,
    active_effect_image: Option<String>,
    group: Option<u32>,
    x: Option<f64>,
    y: Option<f64>,
    unlock_constraint: Option<RawUnlockConstraint>,
    connections: Vec<RawConnectionEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawConnectionEntry {
    to: RawNodeId,
    #[serde(default)]
    orbit: Option<i32>,
    #[serde(default)]
    orbit_x: Option<f64>,
    #[serde(default)]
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
