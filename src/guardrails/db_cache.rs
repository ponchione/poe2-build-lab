use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::Result;
use serde::Deserialize;

use crate::buildspec::BuildSpec;
use crate::db::{DbCacheKey, IndexDb};
use crate::tree::PassiveGraph;

use super::playability_caps::{
    GroupDbCapabilities, LeanCapabilityJson, merge_active_capabilities, merge_support_capabilities,
};

#[derive(Debug, Clone)]
pub(crate) struct QuestOptionSpec {
    pub(crate) act: u8,
    pub(crate) valid_options: BTreeSet<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct CachedEntityCaps {
    pub(crate) is_support: bool,
    pub(crate) caps: GroupDbCapabilities,
    pub(crate) granted_effect_id_lower: Option<String>,
}

#[derive(Debug)]
pub(crate) struct GuardrailDbCache {
    pub(crate) quest_options: BTreeMap<String, QuestOptionSpec>,
    pub(crate) timeless_uniques_lower: HashSet<String>,
    pub(crate) support_ids_lower: HashSet<String>,
    pub(crate) gem_caps_by_id_lower: HashMap<String, CachedEntityCaps>,
    pub(crate) skill_caps_by_id_lower: HashMap<String, CachedEntityCaps>,
}

#[derive(Deserialize)]
struct LeanQuestRewardJson {
    #[serde(default)]
    config_var: Option<String>,
    #[serde(default)]
    options: Vec<String>,
    #[serde(default)]
    act: u8,
}

type CachedEntry = (DbCacheKey, Arc<GuardrailDbCache>);
static GUARDRAIL_DB_CACHE: OnceLock<Mutex<Option<CachedEntry>>> = OnceLock::new();

impl GuardrailDbCache {
    pub(crate) fn load_or_cached(db: &IndexDb) -> Result<Arc<Self>> {
        let key = db.readonly_cache_key();
        if let Some(k) = key {
            let guard = GUARDRAIL_DB_CACHE
                .get_or_init(|| Mutex::new(None))
                .lock()
                .expect("guardrail db cache mutex poisoned");
            if let Some((ck, cv)) = guard.as_ref()
                && ck == k
            {
                return Ok(Arc::clone(cv));
            }
        }
        let loaded = Arc::new(Self::load(db)?);
        if let Some(k) = key {
            let mut guard = GUARDRAIL_DB_CACHE
                .get_or_init(|| Mutex::new(None))
                .lock()
                .expect("guardrail db cache mutex poisoned");
            *guard = Some((k.clone(), Arc::clone(&loaded)));
        }
        Ok(loaded)
    }

    fn load(db: &IndexDb) -> Result<Self> {
        let conn = db.connection();

        let mut quest_options = BTreeMap::new();
        {
            let mut stmt =
                conn.prepare_cached("SELECT json FROM entities WHERE kind = 'quest_reward'")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows {
                let raw = row?;
                let val: LeanQuestRewardJson = serde_json::from_str(&raw)?;
                let Some(var) = val.config_var else {
                    continue;
                };
                if val.options.is_empty() {
                    continue;
                }
                let mut valid_options = BTreeSet::new();
                valid_options.insert("None".to_string());
                valid_options.extend(val.options);
                quest_options.insert(
                    var,
                    QuestOptionSpec {
                        act: val.act,
                        valid_options,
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
            quest_options,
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

    pub(crate) fn is_support_gem_id(&self, gem_id: &str) -> Option<bool> {
        let lower = gem_id.trim().to_ascii_lowercase();
        if self.support_ids_lower.contains(&lower) {
            return Some(true);
        }
        self.gem_caps_by_id_lower.get(&lower).map(|c| c.is_support)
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

fn strip_anoint_tags(line: &str) -> &str {
    let mut s = line.trim();
    for prefix in ["{enchant}", "{crafted}", "{implicit}"] {
        if s.len() >= prefix.len()
            && let Some(head) = s.get(..prefix.len())
            && head.eq_ignore_ascii_case(prefix)
        {
            s = s[prefix.len()..].trim_start();
        }
    }
    for suffix in ["(enchant)", "(implicit)", "(crafted)"] {
        if s.len() >= suffix.len() {
            let split_at = s.len() - suffix.len();
            if let Some(tail) = s.get(split_at..)
                && tail.eq_ignore_ascii_case(suffix)
            {
                s = s[..split_at].trim_end();
            }
        }
    }
    s
}

pub(crate) fn item_allocates_passive_name(spec: &BuildSpec, target: &str) -> bool {
    for item in &spec.items {
        if !super::types::is_item_equipped_or_socketed(spec, item) {
            continue;
        }
        for line in item.raw.lines() {
            let clean = strip_anoint_tags(line);
            if let Some(head) = clean.get(..10)
                && head.eq_ignore_ascii_case("allocates ")
                && clean[10..].trim().eq_ignore_ascii_case(target)
            {
                return true;
            }
        }
    }
    false
}
