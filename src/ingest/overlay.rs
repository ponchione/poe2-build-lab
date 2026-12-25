use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::db::{CoverageLine, VALID_ENTITY_KINDS};

use super::lua_dump::json_strs;
use super::overlay_enrich::{derive_overlay_body, enrich_overlay_payload};
use super::skilltree_schema::compute_entity_mat_cols_from_json;
use super::tables::TableInserter;
use super::types::OverlaySummary;
use super::util::{push_unique, sha256_hex};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayFile {
    pub schema_version: u32,
    pub target_patch: String,
    #[serde(default)]
    pub entities: Vec<OverlayEntity>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayEntity {
    pub kind: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub scope: String,
    pub source_url: String,
    pub verified_on: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub body: Option<String>,
    pub payload: toml::Value,
    #[serde(default)]
    pub coverage: Vec<CoverageLine>,
}

impl OverlayFile {
    pub fn load_and_validate(path: &Path) -> Result<(Self, String)> {
        let bytes = fs::read(path)
            .with_context(|| format!("failed to read overlay file {}", path.display()))?;
        let sha256 = sha256_hex(&bytes);
        let text = String::from_utf8(bytes)
            .with_context(|| format!("overlay file {} is not valid UTF-8", path.display()))?;
        let parsed: Self = toml::from_str(&text)
            .with_context(|| format!("failed to parse overlay TOML {}", path.display()))?;
        parsed.validate()?;
        Ok((parsed, sha256))
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1 {
            bail!(
                "unsupported overlay schema_version {} (expected 1)",
                self.schema_version
            );
        }
        if self.target_patch.trim().is_empty() {
            bail!("overlay target_patch must not be empty");
        }
        let mut seen_keys: BTreeSet<(&str, &str, &str)> = BTreeSet::new();
        let mut seen_single_scope_keys: BTreeSet<(&str, &str)> = BTreeSet::new();
        for (idx, ent) in self.entities.iter().enumerate() {
            if !VALID_ENTITY_KINDS.contains(&ent.kind.as_str()) {
                bail!(
                    "overlay entity #{idx} has invalid kind '{}' (expected one of {:?})",
                    ent.kind,
                    VALID_ENTITY_KINDS
                );
            }
            if ent.id.trim().is_empty() {
                bail!("overlay entity #{idx} has empty id");
            }
            let label = format!("overlay entity #{idx} ({}:{})", ent.kind, ent.id);
            if ent.name.trim().is_empty() {
                bail!("{label} has empty name");
            }
            if !seen_keys.insert((&ent.kind, &ent.id, &ent.scope)) {
                bail!(
                    "overlay entity #{idx} has duplicate key ({}:{}:scope={:?})",
                    ent.kind,
                    ent.id,
                    ent.scope
                );
            }
            if is_single_scope_overlay_kind(&ent.kind)
                && !seen_single_scope_keys.insert((&ent.kind, &ent.id))
            {
                bail!(
                    "overlay entity #{idx} duplicates single-scope entity ({}:{})",
                    ent.kind,
                    ent.id
                );
            }
            if !is_valid_http_url(&ent.source_url) {
                bail!(
                    "{label} must specify an http(s) source_url, got '{}'",
                    ent.source_url
                );
            }
            if !is_iso_date(&ent.verified_on) {
                bail!(
                    "{label} must specify a valid calendar date verified_on as YYYY-MM-DD, got '{}'",
                    ent.verified_on
                );
            }
            if !ent.payload.is_table() {
                bail!("{label} payload must be a TOML table");
            }
            for cov in &ent.coverage {
                if !matches!(cov.status.as_str(), "full" | "partial" | "none") {
                    bail!("{label} has invalid coverage status '{}'", cov.status);
                }
            }
        }
        Ok(())
    }
}

fn is_single_scope_overlay_kind(kind: &str) -> bool {
    matches!(
        kind,
        "gem" | "support" | "skill" | "unique" | "base" | "inventory_slot" | "world_area"
    )
}

fn is_valid_http_url(s: &str) -> bool {
    let Some(rest) = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
    else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty() && !host.chars().any(char::is_whitespace)
}

pub(super) fn is_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    if !(b.len() == 10
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit))
    {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        s[0..4].parse::<u32>(),
        s[5..7].parse::<u32>(),
        s[8..10].parse::<u32>(),
    ) else {
        return false;
    };
    let is_leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => return false,
    };
    year >= 1970 && (1..=max_day).contains(&day)
}

pub(super) fn apply_overlay(
    conn: &Connection,
    overlay: &OverlayFile,
    overlay_path: &str,
    overlay_sha256: &str,
    inserter: &mut TableInserter<'_, '_>,
) -> Result<OverlaySummary> {
    let upstream_matches: Vec<bool> = {
        let mut exists_stmt = conn.prepare(
            "SELECT EXISTS(\
                SELECT 1 FROM entities \
                WHERE kind = ?1 AND id = ?2 \
                  AND (scope = ?3 OR (scope = '' AND kind != 'passive') OR (?3 = '' AND kind != 'passive'))\
             )",
        )?;
        let exists = |ent: &OverlayEntity| {
            exists_stmt.query_row([&ent.kind, &ent.id, &ent.scope], |r| r.get(0))
        };
        overlay
            .entities
            .iter()
            .map(exists)
            .collect::<rusqlite::Result<_>>()?
    };

    let mut superseded_ids = Vec::new();

    for (ent, upstream_exists) in overlay.entities.iter().zip(upstream_matches) {
        if upstream_exists {
            superseded_ids.push(format!("{}:{}", ent.kind, ent.id));
            continue;
        }

        let payload = serde_json::to_value(&ent.payload).with_context(|| {
            format!(
                "failed to convert overlay payload for {}:{}",
                ent.kind, ent.id
            )
        })?;
        let JsonValue::Object(mut payload) = payload else {
            bail!("overlay payload for {}:{} is not a table", ent.kind, ent.id);
        };
        enrich_overlay_payload(ent, &mut payload);

        let cov = inserter.record_coverage(&ent.kind, &ent.id, &ent.scope, &ent.coverage)?;

        let mut tags: Vec<String> = Vec::new();
        let payload_tags = json_strs(&payload, &["category", "item_type", "base_name", "league"]);
        for tag in ent.tags.iter().map(String::as_str).chain(payload_tags) {
            push_unique(&mut tags, tag.trim());
        }
        push_unique(&mut tags, "overlay");

        let mut body: Vec<String> = Vec::new();
        let payload_body = derive_overlay_body(&payload);
        let ent_body = ent.body.as_deref().unwrap_or("");
        for line in ent_body.lines().chain(payload_body.lines()) {
            push_unique(&mut body, line.trim());
        }
        inserter.record_entity_and_fts(
            (&ent.kind, &ent.id, &ent.scope),
            (&ent.name, &ent.name),
            compute_entity_mat_cols_from_json(&ent.kind, &ent.id, &payload),
            &payload,
            &cov,
            (&tags.join(" "), &body.join("\n")),
        )?;
    }

    Ok(OverlaySummary {
        path: overlay_path.to_string(),
        sha256: overlay_sha256.to_string(),
        total_entries: overlay.entities.len(),
        applied: overlay.entities.len() - superseded_ids.len(),
        superseded: superseded_ids.len(),
        superseded_ids,
    })
}
