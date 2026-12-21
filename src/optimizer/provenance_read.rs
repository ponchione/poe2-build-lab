use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::character::resolve_spec_target;
use crate::config::WorkspacePaths;
use crate::db::NodeInspection;
use crate::tree::PassiveGraph;

use super::provenance::{
    NodeReason, PROVENANCE_SCHEMA, PickProvenance, ProvenanceRun, RunTool, allocated_weapon_sets,
    spec_node_attribute,
};
use super::provenance_why::{
    attr_title, format_anoint_note, format_dropped_why, format_recorded_why, tool_label,
};

pub fn provenance_path_for(spec_path: &Path) -> PathBuf {
    spec_path.with_extension("provenance.json")
}

pub fn write_pick_provenance(spec_path: &Path, prov: &PickProvenance) -> Result<PathBuf> {
    let path = provenance_path_for(spec_path);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create parent directory for {}", path.display()))?;
    }
    let body =
        serde_json::to_string_pretty(prov).context("failed to serialize PickProvenance to JSON")?;
    fs::write(&path, body)
        .with_context(|| format!("failed to write pick provenance to {}", path.display()))?;
    Ok(path)
}

pub fn read_pick_provenance(spec_path: &Path) -> Result<Option<PickProvenance>> {
    let path = provenance_path_for(spec_path);
    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(e).with_context(|| {
                format!("failed to read pick provenance from {}", path.display())
            });
        }
    };
    let prov: PickProvenance = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse pick provenance JSON at {}", path.display()))?;
    if prov.schema != PROVENANCE_SCHEMA {
        bail!(
            "unsupported pick provenance schema {} in {} (expected {PROVENANCE_SCHEMA})",
            prov.schema,
            path.display()
        );
    }
    Ok(Some(prov))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceStatus {
    Recorded,
    Dropped,
    AddedAfterRun,
    RemovedAfterRun,
    NotAllocated,
    NoProvenance,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunSummary {
    pub tool: RunTool,
    pub created_at: String,
    pub seed: u64,
    pub exploration_noise: f64,
    pub profile: String,
    pub milestone: String,
    pub poe2lab_rev: String,
    pub pob2_rev: String,
    pub skilltree_rev: String,
    pub passed: Option<bool>,
}

impl RunSummary {
    fn from_run(run: &ProvenanceRun) -> Self {
        Self {
            tool: run.tool,
            created_at: run.created_at.clone(),
            seed: run.seed,
            exploration_noise: run.exploration_noise,
            profile: run.profile.clone(),
            milestone: run.milestone.clone(),
            poe2lab_rev: run.poe2lab_rev.clone(),
            pob2_rev: run.upstream.pob2_rev.clone(),
            skilltree_rev: run.upstream.skilltree_rev.clone(),
            passed: run.audit.as_ref().map(|a| a.passed),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeProvenanceView {
    pub file: String,
    pub status: ProvenanceStatus,
    pub tree_changed: bool,
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<NodeReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeReport {
    #[serde(flatten)]
    pub node: NodeInspection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<NodeProvenanceView>,
}

fn is_tree_changed(prov: &PickProvenance, spec: &BuildSpec, allocated: &BTreeMap<u32, u8>) -> bool {
    if allocated.len() != prov.nodes.len() {
        return true;
    }
    for (&nid, &ws) in allocated {
        let Some(rec) = prov.nodes.get(&nid) else {
            return true;
        };
        if rec.weapon_set != ws || rec.attribute.as_deref() != spec_node_attribute(spec, nid) {
            return true;
        }
    }
    false
}

pub fn node_provenance_view(
    file: &Path,
    prov: Option<&PickProvenance>,
    graph: &PassiveGraph,
    spec: &BuildSpec,
    node_id: u32,
) -> NodeProvenanceView {
    let file_str = file.display().to_string();
    let Some(prov) = prov else {
        return NodeProvenanceView {
            file: file_str,
            status: ProvenanceStatus::NoProvenance,
            tree_changed: false,
            why: "No provenance file next to this spec (it was not written by optimize --out or solve-tree --out)".to_string(),
            reason: None,
            run: None,
        };
    };

    let allocated = allocated_weapon_sets(spec);
    let tree_changed = is_tree_changed(prov, spec, &allocated);
    let is_alloc = allocated.contains_key(&node_id);
    let rec = prov.nodes.get(&node_id);
    let dropped_match = prov.run.dropped.iter().find(|d| d.node_id == node_id);
    let anoint_match = prov.run.anoint.as_ref().filter(|a| a.node_id == node_id);

    let (status, mut why) = match (is_alloc, rec, dropped_match) {
        (true, Some(reason), _) => {
            let mut text = format_recorded_why(
                node_id,
                reason,
                graph,
                spec,
                &allocated,
                &prov.run.staged_attribute_flips,
            );
            if let Some(cur) = spec_node_attribute(spec, node_id)
                && reason.attribute.as_deref() != Some(cur)
            {
                text.push_str(&format!(
                    " (attribute changed to {} after the run)",
                    attr_title(cur)
                ));
            }
            (ProvenanceStatus::Recorded, text)
        }
        (true, None, _) => (
            ProvenanceStatus::AddedAfterRun,
            format!(
                "Added after the {} run (hand edit or another tool)",
                tool_label(prov.run.tool)
            ),
        ),
        (false, _, Some(dropped)) => (
            ProvenanceStatus::Dropped,
            format_dropped_why(dropped, graph, spec),
        ),
        (false, Some(reason), None) => (
            ProvenanceStatus::RemovedAfterRun,
            format!(
                "Removed after the run; it was: {}",
                format_recorded_why(
                    node_id,
                    reason,
                    graph,
                    spec,
                    &allocated,
                    &prov.run.staged_attribute_flips,
                )
            ),
        ),
        (false, None, None) => (
            ProvenanceStatus::NotAllocated,
            "Not allocated in this spec".to_string(),
        ),
    };

    if let Some(anoint) = anoint_match {
        let note = format_anoint_note(anoint);
        if status == ProvenanceStatus::NotAllocated {
            why = note;
        } else {
            why.push_str(&format!(" · {note}"));
        }
    }

    NodeProvenanceView {
        file: file_str,
        status,
        tree_changed,
        why,
        reason: rec.cloned(),
        run: Some(RunSummary::from_run(&prov.run)),
    }
}

pub fn plan_why_map(
    prov: &PickProvenance,
    graph: &PassiveGraph,
    spec: &BuildSpec,
) -> BTreeMap<u32, String> {
    let allocated = allocated_weapon_sets(spec);
    let mut out = BTreeMap::new();
    for &nid in allocated.keys() {
        out.insert(
            nid,
            node_provenance_view(Path::new(""), Some(prov), graph, spec, nid).why,
        );
    }
    out
}

pub fn node_report(
    paths: &WorkspacePaths,
    node: NodeInspection,
    spec: Option<&str>,
    char_slug: Option<&str>,
) -> Result<NodeReport> {
    if spec.is_none() && char_slug.is_none() {
        return Ok(NodeReport {
            node,
            provenance: None,
        });
    }
    let target = resolve_spec_target(paths, spec, char_slug)?;
    let spec_path = PathBuf::from(&target.input);
    let is_spec_ext = spec_path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("toml") || e.eq_ignore_ascii_case("json"));
    if !is_spec_ext || !spec_path.is_file() {
        bail!("provenance needs a spec file");
    }
    let build_spec = BuildSpec::from_file(&spec_path)?;
    let graph = PassiveGraph::load_cached_from_workspace(paths)?;
    let prov = read_pick_provenance(&spec_path)?;
    let prov_path = provenance_path_for(&spec_path);
    let view = node_provenance_view(&prov_path, prov.as_ref(), &graph, &build_spec, node.node_id);
    Ok(NodeReport {
        node,
        provenance: Some(view),
    })
}
