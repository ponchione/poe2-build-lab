use anyhow::Result;

use crate::buildspec::{BuildSpec, UptimeClaim};
use crate::db::IndexDb;

use super::profiles::GuardrailProfile;
use super::types::{
    is_item_equipped_or_socketed, item_matches_target, strip_canonical_entity_prefix,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SustainResource {
    Mana,
    Life,
}

impl SustainResource {
    fn keyword(self) -> &'static str {
        match self {
            Self::Mana => "mana",
            Self::Life => "life",
        }
    }
}

pub(crate) fn spec_has_claimed_resource_sustain(
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    resource: SustainResource,
    db: Option<&IndexDb>,
) -> Result<bool> {
    spec.uptime_claims
        .iter()
        .try_fold(false, |acc, c| -> Result<bool> {
            Ok(acc
                || claim_provides_resource_sustain(
                    c,
                    spec,
                    profile.config.headline_min_uptime,
                    resource,
                    db,
                )?)
        })
}

fn claim_provides_resource_sustain(
    claim: &UptimeClaim,
    spec: &BuildSpec,
    headline_min_uptime: f64,
    resource: SustainResource,
    db: Option<&IndexDb>,
) -> Result<bool> {
    if claim.uptime < headline_min_uptime {
        return Ok(false);
    }
    let var_lower = claim.var.trim().to_ascii_lowercase();
    if var_lower.starts_with("multiplier") {
        return Ok(false);
    }

    let kind_lower = claim.source.kind.trim().to_ascii_lowercase();
    let src_id = strip_canonical_entity_prefix(&kind_lower, &claim.source.id);
    if src_id.is_empty() {
        return Ok(false);
    }

    if let Some(db) = db {
        let kinds: Option<&[&str]> = match kind_lower.as_str() {
            "gem" | "skill" | "support" => Some(&["gem", "skill", "support"]),
            "passive" | "node" | "keystone" | "notable" | "ascendancy" => {
                Some(&["passive", "ascendancy"])
            }
            _ => None,
        };
        if let Some(kinds) = kinds {
            return Ok(
                lookup_entity_json_by_id_or_name(db, kinds, src_id)?.is_some_and(|val| {
                    json_any_str(&val, |s| line_describes_resource_sustain(s, resource))
                }),
            );
        }
    }

    if let Some(item) = spec
        .items
        .iter()
        .find(|it| is_item_equipped_or_socketed(spec, it) && item_matches_target(it, src_id))
    {
        return Ok(text_describes_resource_sustain(&item.raw, resource));
    }

    let kw = resource.keyword();
    let explicit_var = ["recov", "regen", "leech", "flask", "onkill", "onhit"]
        .iter()
        .any(|suffix| var_lower.contains(&format!("{kw}{suffix}")));
    Ok(explicit_var)
}

fn lookup_entity_json_by_id_or_name(
    db: &IndexDb,
    kinds: &[&str],
    id_or_name: &str,
) -> Result<Option<serde_json::Value>> {
    use rusqlite::OptionalExtension;

    for &kind in kinds {
        if let Some(row) = db.get_entity(kind, id_or_name, "")? {
            return Ok(Some(row.json));
        }
    }
    let mut stmt = db.connection().prepare_cached(
        "SELECT json FROM entities WHERE kind = ?1 AND name = ?2 COLLATE NOCASE AND scope = '' LIMIT 1",
    )?;
    for &kind in kinds {
        if let Some(json_str) = stmt
            .query_row(rusqlite::params![kind, id_or_name], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
        {
            return Ok(Some(serde_json::from_str(&json_str)?));
        }
    }
    Ok(None)
}

fn json_any_str(val: &serde_json::Value, pred: impl Copy + Fn(&str) -> bool) -> bool {
    match val {
        serde_json::Value::String(s) => pred(s),
        serde_json::Value::Array(arr) => arr.iter().any(|v| json_any_str(v, pred)),
        serde_json::Value::Object(map) => map.values().any(|v| json_any_str(v, pred)),
        _ => false,
    }
}

fn text_describes_resource_sustain(raw: &str, resource: SustainResource) -> bool {
    raw.lines()
        .any(|line| line_describes_resource_sustain(line, resource))
}

fn line_describes_resource_sustain(line: &str, resource: SustainResource) -> bool {
    let l = line.trim().to_ascii_lowercase();
    if l.is_empty() {
        return false;
    }
    let has_disqualifier = l.contains("cost")
        || l.contains("reserve")
        || l.contains("drain")
        || l.contains("sacrifice")
        || l.contains("burn")
        || l.contains("spent")
        || l.contains("lose ")
        || l.contains("degen")
        || l.contains("instead of");
    if has_disqualifier {
        return false;
    }
    let kw = resource.keyword();
    if l.contains(&format!("{kw} flask")) {
        return true;
    }
    l.contains(kw)
        && (l.contains("recover")
            || l.contains("regenerat")
            || l.contains("leech")
            || l.contains("recoup")
            || l.contains("restore")
            || l.contains("gain "))
}
