use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::db::{
    ENTITY_FLAG_ASCENDANCY, ENTITY_FLAG_HAS_RECIPE, ENTITY_FLAG_JEWEL_SOCKET, ENTITY_FLAG_KEYSTONE,
    ENTITY_FLAG_NOTABLE, VALID_ENTITY_KINDS,
};

use super::overlay_enrich::{derive_overlay_body, enrich_overlay_payload};
use super::types::{IngestTally, OverlaySummary};
use super::util::sha256_hex;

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
    pub coverage: Vec<OverlayCoverageLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayCoverageLine {
    pub line: String,
    pub status: String,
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
            if ent.name.trim().is_empty() {
                bail!(
                    "overlay entity #{idx} ({}:{}) has empty name",
                    ent.kind,
                    ent.id
                );
            }
            if !seen_keys.insert((ent.kind.as_str(), ent.id.as_str(), ent.scope.as_str())) {
                bail!(
                    "overlay entity #{idx} has duplicate key ({}:{}:scope={:?})",
                    ent.kind,
                    ent.id,
                    ent.scope
                );
            }
            if is_single_scope_overlay_kind(&ent.kind)
                && !seen_single_scope_keys.insert((ent.kind.as_str(), ent.id.as_str()))
            {
                bail!(
                    "overlay entity #{idx} duplicates single-scope entity ({}:{})",
                    ent.kind,
                    ent.id
                );
            }
            if !is_valid_http_url(&ent.source_url) {
                bail!(
                    "overlay entity #{idx} ({}:{}) must specify an http(s) source_url, got '{}'",
                    ent.kind,
                    ent.id,
                    ent.source_url
                );
            }
            if !is_iso_date(&ent.verified_on) {
                bail!(
                    "overlay entity #{idx} ({}:{}) must specify a valid calendar date verified_on as YYYY-MM-DD, got '{}'",
                    ent.kind,
                    ent.id,
                    ent.verified_on
                );
            }
            if !ent.payload.is_table() {
                bail!(
                    "overlay entity #{idx} ({}:{}) payload must be a TOML table",
                    ent.kind,
                    ent.id
                );
            }
            for cov in &ent.coverage {
                if !matches!(cov.status.as_str(), "full" | "partial" | "none") {
                    bail!(
                        "overlay entity #{idx} ({}:{}) has invalid coverage status '{}'",
                        ent.kind,
                        ent.id,
                        cov.status
                    );
                }
            }
        }
        Ok(())
    }
}

fn is_single_scope_overlay_kind(kind: &str) -> bool {
    matches!(
        kind,
        "gem" | "support" | "skill" | "unique" | "base" | "inventory_slot"
    )
}

fn is_valid_http_url(s: &str) -> bool {
    let rest = if let Some(r) = s.strip_prefix("https://") {
        r
    } else if let Some(r) = s.strip_prefix("http://") {
        r
    } else {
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
    let Ok(year) = s[0..4].parse::<u32>() else {
        return false;
    };
    let Ok(month) = s[5..7].parse::<u32>() else {
        return false;
    };
    let Ok(day) = s[8..10].parse::<u32>() else {
        return false;
    };
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let is_leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    day <= max_day
}

pub(super) fn apply_overlay(
    conn: &Connection,
    overlay: &OverlayFile,
    overlay_path: &str,
    overlay_sha256: &str,
    tally: &mut IngestTally,
) -> Result<OverlaySummary> {
    let upstream_matches: Vec<bool> = {
        let mut exists_stmt = conn.prepare(
            "SELECT EXISTS(\
                SELECT 1 FROM entities \
                WHERE kind = ?1 AND id = ?2 \
                  AND (scope = ?3 OR (scope = '' AND kind != 'passive') OR (?3 = '' AND kind != 'passive'))\
             )",
        )?;
        let mut out = Vec::with_capacity(overlay.entities.len());
        for ent in &overlay.entities {
            let exists: bool = exists_stmt
                .query_row(params![&ent.kind, &ent.id, &ent.scope], |r| {
                    Ok(r.get::<_, i64>(0)? != 0)
                })?;
            out.push(exists);
        }
        out
    };

    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities \
         (kind, id, name, scope, json, rank_tier, flags, pob_id, full_name, ascendancy_id, cov_full, cov_partial, cov_none) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;

    let mut applied = 0usize;
    let mut superseded = 0usize;
    let mut superseded_ids = Vec::new();

    for (ent, upstream_exists) in overlay.entities.iter().zip(upstream_matches) {
        if upstream_exists {
            superseded += 1;
            superseded_ids.push(format!("{}:{}", ent.kind, ent.id));
            continue;
        }

        let mut payload_json = serde_json::to_value(&ent.payload).with_context(|| {
            format!(
                "failed to convert overlay payload for {}:{}",
                ent.kind, ent.id
            )
        })?;
        enrich_overlay_payload(ent, &mut payload_json);
        let payload_str = serde_json::to_string(&payload_json)?;

        let (mut cf, mut cp, mut cn) = (0i64, 0i64, 0i64);
        for cov in &ent.coverage {
            cov_stmt.execute(params![
                &ent.kind,
                &ent.id,
                &ent.scope,
                &cov.line,
                &cov.status
            ])?;
            tally.record_coverage(&ent.kind, &cov.status);
            match cov.status.as_str() {
                "full" => cf += 1,
                "partial" => cp += 1,
                "none" => cn += 1,
                _ => {}
            }
        }

        let rank_tier = match ent.kind.as_str() {
            "gem" | "support" | "unique" | "ascendancy" => 0i64,
            "passive" => 2i64,
            _ => 1i64,
        };
        let full_name = payload_json
            .get("full_name")
            .and_then(JsonValue::as_str)
            .unwrap_or("");
        let pob_id = payload_json
            .get("pob_id")
            .and_then(JsonValue::as_str)
            .unwrap_or("");
        let mut ent_flags = 0i64;
        if ent.kind == "passive"
            && let Some(obj) = payload_json.as_object()
        {
            if obj
                .get("isKeystone")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false)
            {
                ent_flags |= ENTITY_FLAG_KEYSTONE;
            }
            if obj
                .get("isNotable")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false)
            {
                ent_flags |= ENTITY_FLAG_NOTABLE;
            }
            if obj
                .get("isJewelSocket")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false)
            {
                ent_flags |= ENTITY_FLAG_JEWEL_SOCKET;
            }
            if obj
                .get("ascendancyId")
                .and_then(JsonValue::as_str)
                .is_some()
            {
                ent_flags |= ENTITY_FLAG_ASCENDANCY;
            }
            if obj
                .get("recipe")
                .and_then(JsonValue::as_array)
                .is_some_and(|a| !a.is_empty())
            {
                ent_flags |= ENTITY_FLAG_HAS_RECIPE;
            }
        }
        ent_stmt.execute(params![
            &ent.kind,
            &ent.id,
            &ent.name,
            &ent.scope,
            &payload_str,
            rank_tier,
            ent_flags,
            pob_id,
            full_name,
            "",
            cf,
            cp,
            cn
        ])?;
        tally.record_entity(&ent.kind);

        let mut tags: Vec<String> = Vec::new();
        for t in &ent.tags {
            let trimmed = t.trim();
            if !trimmed.is_empty() && !tags.iter().any(|existing| existing == trimmed) {
                tags.push(trimmed.to_string());
            }
        }
        if let Some(obj) = payload_json.as_object() {
            for key in ["category", "item_type", "base_name", "league"] {
                if let Some(v) = obj.get(key).and_then(JsonValue::as_str) {
                    let trimmed = v.trim();
                    if !trimmed.is_empty() && !tags.iter().any(|existing| existing == trimmed) {
                        tags.push(trimmed.to_string());
                    }
                }
            }
        }
        if !tags.iter().any(|existing| existing == "overlay") {
            tags.push("overlay".to_string());
        }
        let tags_str = tags.join(" ");

        let mut body_parts: Vec<String> = Vec::new();
        if let Some(ref b) = ent.body {
            for line in b.lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() && !body_parts.iter().any(|e| e == trimmed) {
                    body_parts.push(trimmed.to_string());
                }
            }
        }
        for line in derive_overlay_body(&payload_json).lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !body_parts.iter().any(|e| e == trimmed) {
                body_parts.push(trimmed.to_string());
            }
        }
        let body_str = body_parts.join("\n");
        fts_stmt.execute(params![
            &ent.kind, &ent.id, &ent.scope, &ent.name, &tags_str, &body_str
        ])?;
        tally.record_fts();
        applied += 1;
    }

    Ok(OverlaySummary {
        path: overlay_path.to_string(),
        sha256: overlay_sha256.to_string(),
        total_entries: overlay.entities.len(),
        applied,
        superseded,
        superseded_ids,
    })
}
