use std::collections::{BTreeMap, HashMap, HashSet};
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
        for cls in &self.classes {
            for asc in &cls.ascendancies {
                if let Some(ref internal) = asc.internal_id {
                    if !asc.name.is_empty() {
                        map.insert(asc.name.clone(), internal.clone());
                    }
                    if !asc.id.is_empty() {
                        map.insert(asc.id.clone(), internal.clone());
                    }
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
        let mut out = BTreeMap::new();
        for (k, node) in &self.nodes {
            if let Ok(id) = k.parse::<u32>() {
                out.insert(id, node);
            }
        }
        out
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
    for line in stats {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("Grants ")
            .or_else(|| trimmed.strip_prefix("grants "));
        let Some(rest) = rest else {
            continue;
        };
        let mut parts = rest.split_whitespace();
        let Some(num_tok) = parts.next() else {
            continue;
        };
        let tail = parts.collect::<Vec<_>>().join(" ").to_ascii_lowercase();
        if tail.starts_with("passive skill point")
            && let Ok(val) = num_tok.parse::<u32>()
        {
            return Some(val);
        }
    }
    None
}

/// Reconcile a `SkilltreeExport` loaded from `poe2-skilltree-export/data.json` with PoB2's
/// authoritative `TreeData/1_0/tree.json` so ingested passive rows and edges match PoB2 1:1.
pub(super) fn reconcile_skilltree_export(skilltree: &mut SkilltreeExport, pob: &PobTreeJson) {
    let numeric = pob.numeric_nodes();
    let asc_map = pob.ascendancy_name_to_internal_id();
    let mc_parents = pob.multiple_choice_parents(&numeric);
    let valid_ids: HashSet<u32> = numeric.keys().copied().collect();

    let mut incoming: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&u, pnode) in &numeric {
        for conn in &pnode.connections {
            if conn.id != u && valid_ids.contains(&conn.id) {
                incoming.entry(conn.id).or_default().push(u);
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
        if obj.get("id").is_none_or(JsonValue::is_null) {
            return true;
        }
        k.parse::<u32>().is_ok_and(|id| valid_ids.contains(&id))
    });

    for (&nid, pnode) in &numeric {
        let key = nid.to_string();
        let out_ids: Vec<JsonValue> = pnode
            .connections
            .iter()
            .filter(|c| c.id != nid && valid_ids.contains(&c.id))
            .map(|c| json!(c.id.to_string()))
            .collect();
        let in_ids: Vec<JsonValue> = incoming
            .get(&nid)
            .map(|vs| vs.iter().map(|v| json!(v.to_string())).collect())
            .unwrap_or_default();

        if let Some(JsonValue::Object(obj)) = skilltree.nodes.get_mut(&key) {
            obj.insert("out".to_string(), JsonValue::Array(out_ids));
            obj.insert("in".to_string(), JsonValue::Array(in_ids));
            obj.insert("isFree".to_string(), json!(pnode.is_free_allocate));
            obj.insert(
                "isMultipleChoice".to_string(),
                json!(pnode.is_multiple_choice),
            );
            obj.insert(
                "isMultipleChoiceOption".to_string(),
                json!(pnode.is_multiple_choice_option),
            );
            obj.insert(
                "isMultipleChoiceVariant".to_string(),
                json!(pnode.is_multiple_choice_variant),
            );
            if !pnode.is_multiple_choice_variant {
                obj.remove("variantEffects");
            }
            if let Some(&pid) = mc_parents.get(&nid) {
                obj.insert("multipleChoiceParent".to_string(), json!(pid));
            }
        } else {
            let mut obj = JsonMap::new();
            let sid = pnode
                .string_id
                .clone()
                .unwrap_or_else(|| format!("pob_node_{nid}"));
            obj.insert("id".to_string(), json!(sid));
            obj.insert("skill".to_string(), json!(nid));
            obj.insert("name".to_string(), json!(pnode.name));
            if let Some(ref aname) = pnode.ascendancy_name
                && let Some(aid) = asc_map.get(aname)
            {
                obj.insert("ascendancyId".to_string(), json!(aid));
            }
            if pnode.is_ascendancy_start {
                obj.insert("isAscendancyStart".to_string(), json!(true));
            }
            if pnode.is_notable {
                obj.insert("isNotable".to_string(), json!(true));
            }
            if pnode.is_keystone {
                obj.insert("isKeystone".to_string(), json!(true));
            }
            if pnode.is_jewel_socket {
                obj.insert("isJewelSocket".to_string(), json!(true));
            }
            if pnode.is_only_image {
                obj.insert("isMastery".to_string(), json!(true));
            }
            if pnode.is_attribute {
                obj.insert("isGenericAttribute".to_string(), json!(true));
            }
            if pnode.is_free_allocate {
                obj.insert("isFree".to_string(), json!(true));
            }
            if pnode.is_multiple_choice {
                obj.insert("isMultipleChoice".to_string(), json!(true));
            }
            if pnode.is_multiple_choice_option {
                obj.insert("isMultipleChoiceOption".to_string(), json!(true));
            }
            if let Some(&pid) = mc_parents.get(&nid) {
                obj.insert("multipleChoiceParent".to_string(), json!(pid));
            }
            if pnode.is_multiple_choice_variant {
                obj.insert("isMultipleChoiceVariant".to_string(), json!(true));
                let ve: Vec<JsonValue> = pnode
                    .variant_options()
                    .into_iter()
                    .map(|opt| {
                        json!({
                            "effect": opt.effect_id,
                            "name": opt.name,
                            "stats": opt.stats,
                        })
                    })
                    .collect();
                obj.insert("variantEffects".to_string(), JsonValue::Array(ve));
            }
            if let Some(pts) = parse_granted_passive_points_from_stats(&pnode.stats) {
                obj.insert("grantedPassivePoints".to_string(), json!(pts));
            }
            obj.insert("stats".to_string(), json!(pnode.stats));
            if !pnode.recipe.is_empty() {
                obj.insert("recipe".to_string(), json!(pnode.recipe));
            }
            if let Some(g) = pnode.group {
                obj.insert("group".to_string(), json!(g));
            }
            if let Some(o) = pnode.orbit {
                obj.insert("orbit".to_string(), json!(o));
            }
            if let Some(oi) = pnode.orbit_index {
                obj.insert("orbitIndex".to_string(), json!(oi));
            }
            if let Some((x, y)) = pob.node_position(pnode) {
                obj.insert("x".to_string(), json!(x));
                obj.insert("y".to_string(), json!(y));
            }
            obj.insert("out".to_string(), JsonValue::Array(out_ids));
            obj.insert("in".to_string(), JsonValue::Array(in_ids));
            skilltree.nodes.insert(key, JsonValue::Object(obj));
        }
    }
}
