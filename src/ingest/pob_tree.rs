use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::config::WorkspacePaths;

use super::skilltree_schema::SkilltreeExport;

/// Returns the path to PoB2's GGPK-exported 1.0 passive tree JSON.
pub fn pob2_tree_json_path(paths: &WorkspacePaths) -> PathBuf {
    paths
        .pob2_src_dir()
        .join("TreeData")
        .join("1_0")
        .join("tree.json")
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PobTreeJson {
    pub classes: Vec<PobTreeClass>,
    pub groups: Vec<Option<PobTreeGroup>>,
    pub nodes: HashMap<String, PobTreeNode>,
    pub constants: PobTreeConstants,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PobTreeConstants {
    #[serde(rename = "orbitRadii")]
    pub orbit_radii: Vec<f64>,
    #[serde(rename = "orbitAnglesByOrbit")]
    pub orbit_angles_by_orbit: Vec<Vec<f64>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PobTreeClass {
    pub name: String,
    pub ascendancies: Vec<PobTreeAscendancy>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PobTreeAscendancy {
    pub id: String,
    pub name: String,
    #[serde(rename = "internalId")]
    pub internal_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PobTreeGroup {
    pub x: f64,
    pub y: f64,
    pub nodes: Vec<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PobTreeConnection {
    pub id: u32,
    pub orbit: i32,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PobTreeVariantOption {
    pub effect_id: u32,
    pub name: String,
    pub stats: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PobTreeUnlockConstraint {
    pub ascendancy: Option<String>,
    pub nodes: Vec<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PobTreeNode {
    pub skill: Option<u32>,
    pub name: String,
    pub string_id: Option<String>,
    pub ascendancy_name: Option<String>,
    pub is_ascendancy_start: bool,
    pub is_notable: bool,
    pub is_keystone: bool,
    pub is_jewel_socket: bool,
    pub is_only_image: bool,
    pub is_attribute: bool,
    pub is_free_allocate: bool,
    pub is_multiple_choice: bool,
    pub is_multiple_choice_option: bool,
    pub is_multiple_choice_variant: bool,
    pub options: JsonValue,
    pub unlock_constraint: Option<PobTreeUnlockConstraint>,
    pub stats: Vec<String>,
    pub recipe: Vec<String>,
    pub connections: Vec<PobTreeConnection>,
    pub group: Option<u32>,
    pub orbit: Option<u32>,
    pub orbit_index: Option<u32>,
}

impl PobTreeNode {
    pub fn variant_options(&self) -> Vec<PobTreeVariantOption> {
        if !self.options.is_array() {
            return Vec::new();
        }
        serde_json::from_value(self.options.clone()).unwrap_or_default()
    }
}

impl PobTreeJson {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = fs::read(path)
            .with_context(|| format!("failed to read PoB2 tree JSON {}", path.display()))?;
        serde_json::from_slice(&bytes)
            .with_context(|| format!("failed to parse PoB2 tree JSON {}", path.display()))
    }

    pub fn ascendancy_name_to_internal_id(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        for asc in self.classes.iter().flat_map(|cls| &cls.ascendancies) {
            let Some(internal) = &asc.internal_id else {
                continue;
            };
            for key in [&asc.name, &asc.id] {
                if !key.is_empty() {
                    map.insert(key.clone(), internal.clone());
                }
            }
        }
        map
    }

    pub fn group_coords(&self, gid: u32) -> Option<(f64, f64)> {
        let idx = usize::try_from(gid.checked_sub(1)?).ok()?;
        let g = self.groups.get(idx)?.as_ref()?;
        Some((g.x, g.y))
    }

    pub fn node_position(&self, node: &PobTreeNode) -> Option<(f64, f64)> {
        let gid = node.group?;
        let orbit = usize::try_from(node.orbit?).ok()?;
        let oidx = usize::try_from(node.orbit_index?).ok()?;
        let (gx, gy) = self.group_coords(gid)?;
        let radius = *self.constants.orbit_radii.get(orbit)?;
        let angle = *self.constants.orbit_angles_by_orbit.get(orbit)?.get(oidx)?;
        Some((gx + angle.sin() * radius, gy - angle.cos() * radius))
    }

    pub fn numeric_nodes(&self) -> BTreeMap<u32, &PobTreeNode> {
        self.nodes
            .iter()
            .filter_map(|(key, node)| Some((key.parse().ok()?, node)))
            .collect()
    }

    pub fn multiple_choice_parents(
        &self,
        numeric: &BTreeMap<u32, &PobTreeNode>,
    ) -> HashMap<u32, u32> {
        let mut parents = HashMap::new();
        for (&pid, pnode) in numeric {
            if !pnode.is_multiple_choice {
                continue;
            }
            for conn in &pnode.connections {
                if numeric
                    .get(&conn.id)
                    .is_some_and(|c| c.is_multiple_choice_option)
                {
                    parents.insert(conn.id, pid);
                }
            }
        }
        parents
    }
}

/// Extract granted passive skill points from stat lines such as `"Grants 4 Passive Skill Point"`.
pub fn parse_granted_passive_points_from_stats(stats: &[String]) -> Option<u32> {
    stats.iter().find_map(|line| {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("Grants ")
            .or_else(|| trimmed.strip_prefix("grants "))?;
        let mut words = rest.split_whitespace();
        let points = words.next()?.parse().ok()?;
        let tail = words.collect::<Vec<_>>().join(" ").to_ascii_lowercase();
        tail.starts_with("passive skill point").then_some(points)
    })
}

/// Reconcile a `SkilltreeExport` loaded from `poe2-skilltree-export/data.json` with PoB2's
/// authoritative `TreeData/1_0/tree.json` so ingested passive rows and edges match PoB2 1:1.
pub(super) fn reconcile_skilltree_export(skilltree: &mut SkilltreeExport, pob: &PobTreeJson) {
    let numeric = pob.numeric_nodes();
    let asc_map = pob.ascendancy_name_to_internal_id();
    let mc_parents = pob.multiple_choice_parents(&numeric);

    let mut incoming: HashMap<u32, Vec<String>> = HashMap::new();
    for (&u, pnode) in &numeric {
        for conn in &pnode.connections {
            if conn.id != u && numeric.contains_key(&conn.id) {
                incoming.entry(conn.id).or_default().push(u.to_string());
            }
        }
    }

    skilltree.nodes.retain(|k, val| {
        if k == "root" {
            return true;
        }
        let Some(obj) = val.as_object() else {
            return false;
        };
        obj.get("id").is_none_or(JsonValue::is_null)
            || k.parse().is_ok_and(|id: u32| numeric.contains_key(&id))
    });

    for (&nid, &pnode) in &numeric {
        let mut obj = match skilltree.nodes.remove(&nid.to_string()) {
            Some(JsonValue::Object(mut obj)) => {
                for (key, flag) in [
                    ("isFree", pnode.is_free_allocate),
                    ("isMultipleChoice", pnode.is_multiple_choice),
                    ("isMultipleChoiceOption", pnode.is_multiple_choice_option),
                    ("isMultipleChoiceVariant", pnode.is_multiple_choice_variant),
                ] {
                    obj.insert(key.to_string(), json!(flag));
                }
                if !pnode.is_multiple_choice_variant {
                    obj.remove("variantEffects");
                }
                obj
            }
            _ => pob_only_node(pob, nid, pnode, &asc_map),
        };
        let out_ids: Vec<String> = pnode
            .connections
            .iter()
            .filter(|c| c.id != nid && numeric.contains_key(&c.id))
            .map(|c| c.id.to_string())
            .collect();
        obj.insert("out".to_string(), json!(out_ids));
        obj.insert(
            "in".to_string(),
            json!(incoming.remove(&nid).unwrap_or_default()),
        );
        if let Some(pid) = mc_parents.get(&nid) {
            obj.insert("multipleChoiceParent".to_string(), json!(pid));
        }
        skilltree
            .nodes
            .insert(nid.to_string(), JsonValue::Object(obj));
    }
}

/// Builds a `data.json`-shaped payload for a node that only PoB2's tree has.
fn pob_only_node(
    pob: &PobTreeJson,
    nid: u32,
    pnode: &PobTreeNode,
    asc_map: &HashMap<String, String>,
) -> JsonMap<String, JsonValue> {
    let mut obj = JsonMap::new();
    let sid = pnode
        .string_id
        .clone()
        .unwrap_or_else(|| format!("pob_node_{nid}"));
    obj.insert("id".to_string(), json!(sid));
    obj.insert("skill".to_string(), json!(nid));
    obj.insert("name".to_string(), json!(pnode.name));
    obj.insert("stats".to_string(), json!(pnode.stats));
    for (key, flag) in [
        ("isAscendancyStart", pnode.is_ascendancy_start),
        ("isNotable", pnode.is_notable),
        ("isKeystone", pnode.is_keystone),
        ("isJewelSocket", pnode.is_jewel_socket),
        ("isMastery", pnode.is_only_image),
        ("isGenericAttribute", pnode.is_attribute),
        ("isFree", pnode.is_free_allocate),
        ("isMultipleChoice", pnode.is_multiple_choice),
        ("isMultipleChoiceOption", pnode.is_multiple_choice_option),
        ("isMultipleChoiceVariant", pnode.is_multiple_choice_variant),
    ] {
        if flag {
            obj.insert(key.to_string(), json!(true));
        }
    }
    let asc_id = pnode.ascendancy_name.as_ref().and_then(|n| asc_map.get(n));
    if let Some(asc_id) = asc_id {
        obj.insert("ascendancyId".to_string(), json!(asc_id));
    }
    if pnode.is_multiple_choice_variant {
        let effects: Vec<JsonValue> = pnode
            .variant_options()
            .into_iter()
            .map(|opt| json!({"effect": opt.effect_id, "name": opt.name, "stats": opt.stats}))
            .collect();
        obj.insert("variantEffects".to_string(), json!(effects));
    }
    if !pnode.recipe.is_empty() {
        obj.insert("recipe".to_string(), json!(pnode.recipe));
    }
    for (key, value) in [
        (
            "grantedPassivePoints",
            parse_granted_passive_points_from_stats(&pnode.stats),
        ),
        ("group", pnode.group),
        ("orbit", pnode.orbit),
        ("orbitIndex", pnode.orbit_index),
    ] {
        if let Some(value) = value {
            obj.insert(key.to_string(), json!(value));
        }
    }
    if let Some((x, y)) = pob.node_position(pnode) {
        obj.insert("x".to_string(), json!(x));
        obj.insert("y".to_string(), json!(y));
    }
    obj
}
