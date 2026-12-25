use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use anyhow::Result;
use serde::Deserialize;

use crate::buildspec::{BuildSpec, strip_prefix_ascii_ci, strip_suffix_ascii_ci};
use crate::db::{IndexDb, ReadonlyDbCache};
use crate::tree::PassiveGraph;

use super::playability_caps::{
    GroupDbCapabilities, LeanCapabilityJson, merge_active_capabilities, merge_support_capabilities,
};

#[derive(Debug, Clone)]
pub(crate) struct QuestPassiveSpec {
    pub(crate) act: u8,
    pub(crate) info: String,
}

#[derive(Debug, Clone)]
pub(crate) struct CachedEntityCaps {
    pub(crate) is_support: bool,
    pub(crate) caps: GroupDbCapabilities,
    pub(crate) granted_effect_id_lower: Option<String>,
}

#[derive(Debug)]
pub(crate) struct GuardrailDbCache {
    pub(crate) quest_reward_nodes: BTreeMap<u32, QuestPassiveSpec>,
    pub(crate) timeless_uniques_lower: HashSet<String>,
    pub(crate) support_ids_lower: HashSet<String>,
    pub(crate) gem_caps_by_id_lower: HashMap<String, CachedEntityCaps>,
    pub(crate) skill_caps_by_id_lower: HashMap<String, CachedEntityCaps>,
}

#[derive(Deserialize)]
struct LeanQuestRewardJson {
    #[serde(default)]
    passive_node_id: Option<u32>,
    #[serde(default)]
    info: String,
    #[serde(default)]
    act: u8,
}

static GUARDRAIL_DB_CACHE: ReadonlyDbCache<GuardrailDbCache> = ReadonlyDbCache::new();

impl GuardrailDbCache {
    pub(crate) fn load_or_cached(db: &IndexDb) -> Result<Arc<Self>> {
        GUARDRAIL_DB_CACHE.get_or_load(db, Self::load)
    }

    fn load(db: &IndexDb) -> Result<Self> {
        let conn = db.connection();

        let mut quest_reward_nodes = BTreeMap::new();
        {
            let mut stmt =
                conn.prepare_cached("SELECT json FROM entities WHERE kind = 'quest_reward'")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows {
                let raw = row?;
                let val: LeanQuestRewardJson = serde_json::from_str(&raw)?;
                let Some(nid) = val.passive_node_id else {
                    continue;
                };
                quest_reward_nodes.insert(
                    nid,
                    QuestPassiveSpec {
                        act: val.act,
                        info: val.info,
                    },
                );
            }
        }

        let mut timeless_uniques_lower = HashSet::new();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT name FROM entities WHERE kind = 'unique' \
                 AND json_extract(json, '$.base_name') = 'Timeless Jewel' COLLATE NOCASE",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows {
                timeless_uniques_lower.insert(row?.to_ascii_lowercase());
            }
        }

        let mut support_ids_lower = HashSet::with_capacity(512);
        let mut gem_caps_by_id_lower = HashMap::with_capacity(1600);
        let mut skill_caps_by_id_lower = HashMap::with_capacity(1600);
        {
            let mut stmt = conn.prepare_cached(
                "SELECT kind, id, pob_id, json FROM entities \
                 WHERE kind IN ('gem', 'support', 'skill') AND scope = ''",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?;
            for row in rows {
                let (kind, id, pob_id, json_str) = row?;
                let val: LeanCapabilityJson = serde_json::from_str(&json_str)?;
                let is_support = kind == "support" || val.is_support;
                let mut caps = GroupDbCapabilities::default();
                if is_support {
                    merge_support_capabilities(&val, &mut caps);
                } else {
                    merge_active_capabilities(&val, &mut caps);
                }
                let granted_effect_id_lower = val
                    .granted_effect_id
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_ascii_lowercase());
                let id_lower = id.to_ascii_lowercase();
                if is_support && kind != "skill" {
                    support_ids_lower.insert(id_lower.clone());
                    if let Some(ref pid) = pob_id
                        && !pid.is_empty()
                    {
                        support_ids_lower.insert(pid.to_ascii_lowercase());
                    }
                }
                let entry = CachedEntityCaps {
                    is_support,
                    caps,
                    granted_effect_id_lower,
                };
                if kind == "skill" {
                    skill_caps_by_id_lower.insert(id_lower, entry);
                } else {
                    if let Some(ref pid) = pob_id
                        && !pid.is_empty()
                    {
                        gem_caps_by_id_lower.insert(pid.to_ascii_lowercase(), entry.clone());
                    }
                    gem_caps_by_id_lower.insert(id_lower, entry);
                }
            }
        }

        Ok(Self {
            quest_reward_nodes,
            timeless_uniques_lower,
            support_ids_lower,
            gem_caps_by_id_lower,
            skill_caps_by_id_lower,
        })
    }

    pub(crate) fn is_timeless_unique(&self, title: &str) -> bool {
        self.timeless_uniques_lower
            .contains(&title.trim().to_ascii_lowercase())
    }

    /// Whether `gem_id` names a support gem, judging IDs missing from the index by their text.
    pub(crate) fn is_support_gem_id(&self, gem_id: &str) -> bool {
        let lower = gem_id.trim().to_ascii_lowercase();
        self.support_ids_lower.contains(&lower)
            || self
                .gem_caps_by_id_lower
                .get(&lower)
                .map_or_else(|| lower.contains("supportgem"), |c| c.is_support)
    }
}

pub(crate) fn prewarm_readonly_caches(db: &IndexDb) -> Result<()> {
    let _ = GuardrailDbCache::load_or_cached(db)?;
    let _ = super::starter_catalog::StarterGearCatalog::load_or_cached(db)?;
    Ok(())
}

pub(crate) fn append_static_passive_variant_issues(
    spec: &BuildSpec,
    nid: u32,
    graph: &PassiveGraph,
    db: &IndexDb,
    issues: &mut Vec<String>,
) -> Result<()> {
    let Some(&eff_id) = spec.tree.variants.get(&nid) else {
        return Ok(());
    };
    let id_str = nid.to_string();
    let scope = format!("variant:{eff_id}");
    let mut stmt = db.connection().prepare_cached(
        "SELECT line, status FROM coverage \
         WHERE kind = 'passive' AND id = ?1 AND scope = ?2 \
         ORDER BY rowid",
    )?;
    let rows: Vec<(String, String)> = stmt
        .query_map(rusqlite::params![&id_str, &scope], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let node_name = graph
        .node(nid)
        .map(|n| n.name.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("passive");
    if rows.is_empty() {
        if let Some(eff) = graph.node(nid).and_then(|n| n.variant_effect(eff_id)) {
            for stat in &eff.clean_stats {
                let line = stat.trim();
                if !line.is_empty() && !issues.iter().any(|existing| existing.contains(line)) {
                    issues.push(format!(
                        "passive {nid} ('{node_name}' variant {eff_id}) unparsed: {line}"
                    ));
                }
            }
        }
        return Ok(());
    }
    for (line, status) in rows {
        if status != "none" && status != "partial" {
            continue;
        }
        if issues.iter().any(|existing| existing.contains(&line)) {
            continue;
        }
        let label = if status == "partial" {
            "partial"
        } else {
            "unparsed"
        };
        issues.push(format!(
            "passive {nid} ('{node_name}' variant {eff_id}) {label}: {line}"
        ));
    }
    Ok(())
}

/// The strings in the JSON array `json[key]`, or none when it is missing or not an array.
pub(crate) fn json_strs<'a>(
    json: &'a serde_json::Value,
    key: &str,
) -> impl Iterator<Item = &'a str> + use<'a> {
    json.get(key)
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
}

/// Stat lines of a `passive` row: `clean_stats`, or `stats` when the row has none.
pub(crate) fn passive_row_stats(json: &serde_json::Value) -> impl Iterator<Item = &str> {
    let has_clean = json.get("clean_stats").is_some();
    json_strs(json, if has_clean { "clean_stats" } else { "stats" })
}

fn strip_anoint_tags(line: &str) -> &str {
    let mut s = line.trim();
    for prefix in ["{enchant}", "{crafted}", "{implicit}"] {
        if let Some(rest) = strip_prefix_ascii_ci(s, prefix) {
            s = rest.trim_start();
        }
    }
    for suffix in ["(enchant)", "(implicit)", "(crafted)"] {
        if let Some(rest) = strip_suffix_ascii_ci(s, suffix) {
            s = rest.trim_end();
        }
    }
    s
}

pub(crate) fn item_allocates_passive_name(spec: &BuildSpec, target: &str) -> bool {
    spec.items.iter().any(|item| {
        super::types::is_item_equipped_or_socketed(spec, item)
            && item.raw.lines().any(|line| {
                strip_prefix_ascii_ci(strip_anoint_tags(line), "allocates ")
                    .is_some_and(|rest| rest.trim().eq_ignore_ascii_case(target))
            })
    })
}
