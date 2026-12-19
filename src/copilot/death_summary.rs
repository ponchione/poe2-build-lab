use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

use super::death_log::{DeathDamageKind, DeathDamageType, DeathHistorySummary, FloorRelevance};

/// Normalize raw `--area-mods` CLI entries (supports repeated flags and comma/semicolon-separated strings).
pub fn parse_area_mods(raw_mods: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in raw_mods {
        for part in split_area_mod_list(entry) {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

fn split_area_mod_list(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    for (idx, &b) in bytes.iter().enumerate() {
        let is_sep = b == b';'
            || (b == b','
                && !(idx > 0
                    && idx + 1 < bytes.len()
                    && bytes[idx - 1].is_ascii_digit()
                    && bytes[idx + 1].is_ascii_digit()));
        if is_sep {
            parts.push(&s[start..idx]);
            start = idx + 1;
        }
    }
    parts.push(&s[start..]);
    parts
}

pub(crate) struct AreaModAnalysis {
    pub(crate) resist_pressure: bool,
    pub(crate) recovery_pressure: bool,
    pub(crate) factors: Vec<String>,
}

pub(crate) fn analyze_area_mods(area_mods: &[String]) -> AreaModAnalysis {
    let mut resist_pressure = false;
    let mut recovery_pressure = false;
    let mut factors = Vec::new();

    for m in area_mods {
        let l = m.to_ascii_lowercase();
        if l.contains("minus max")
            || l.contains("-max")
            || l.contains("maximum resistance")
            || l.contains("exposure")
            || l.contains("elemental weakness")
            || l.contains("ele weakness")
            || l.contains("vulnerability")
            || l.contains("penetrat")
            || l.contains("curse")
        {
            resist_pressure = true;
            factors.push(format!("resist/curse pressure: '{m}'"));
        }
        if l.contains("less recovery")
            || l.contains("reduced recovery")
            || l.contains("cannot regenerate")
            || l.contains("no regen")
            || l.contains("cannot leech")
        {
            recovery_pressure = true;
            factors.push(format!("recovery penalty: '{m}'"));
        }
        if l.contains("critical") || l.contains("crit") {
            factors.push(format!("crit spike multiplier: '{m}'"));
        }
        if l.contains("extra physical")
            || l.contains("extra fire")
            || l.contains("extra cold")
            || l.contains("extra lightning")
            || l.contains("extra chaos")
            || l.contains("extra damage")
            || l.contains("as extra")
        {
            factors.push(format!("added enemy damage scaling: '{m}'"));
        }
        if l.contains("less armour")
            || l.contains("less evasion")
            || l.contains("less block")
            || l.contains("reduced block")
        {
            factors.push(format!("defence reduction: '{m}'"));
        }
    }

    AreaModAnalysis {
        resist_pressure,
        recovery_pressure,
        factors,
    }
}

#[derive(Deserialize)]
struct DeathSummaryRow {
    damage_type: DeathDamageType,
    kind: DeathDamageKind,
    #[serde(default)]
    implicated_floors: Vec<ImplicatedFloorSummary>,
}

#[derive(Deserialize)]
struct ImplicatedFloorSummary {
    floor_key: String,
    relevance: FloorRelevance,
}

/// Stream a `deaths.jsonl` file using a minimal projection struct so summary aggregation skips
/// full `DeathLogEntry` prose/notes allocations.
pub fn summarize_death_history_from_path(log_path: &Path) -> Result<DeathHistorySummary> {
    if !log_path.is_file() {
        return Ok(DeathHistorySummary::default());
    }
    let file = fs::File::open(log_path)
        .with_context(|| format!("failed to read death log {}", log_path.display()))?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    let mut line_no = 0usize;
    let mut summary = DeathHistorySummary::default();
    loop {
        line.clear();
        let bytes = reader
            .read_line(&mut line)
            .with_context(|| format!("failed to read death log {}", log_path.display()))?;
        if bytes == 0 {
            break;
        }
        line_no += 1;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: DeathSummaryRow = serde_json::from_str(trimmed).with_context(|| {
            format!("invalid JSONL record at {}:{}", log_path.display(), line_no)
        })?;
        summary.total_deaths += 1;
        *summary
            .by_damage_type
            .entry(parsed.damage_type.as_str().to_string())
            .or_insert(0) += 1;
        *summary
            .by_kind
            .entry(parsed.kind.as_str().to_string())
            .or_insert(0) += 1;
        for f in parsed.implicated_floors {
            if f.relevance == FloorRelevance::Primary {
                *summary.by_primary_floor.entry(f.floor_key).or_insert(0) += 1;
            }
        }
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkspacePaths;
    use crate::copilot::death_eval::prepare_death_log;
    use crate::copilot::{
        DeathLogEntry, DeathLogOptions, DeathLogResources, finish_death_log, read_death_entries,
        summarize_death_history,
    };

    #[test]
    fn prepare_death_log_and_streaming_summary_match_full_entries() {
        let paths = WorkspacePaths::discover(Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
            .expect("workspace paths");
        let spec_path = paths
            .root
            .join("tests/fixtures/regress/shadow_infiltrator_endgame.toml")
            .display()
            .to_string();
        let tmp = tempfile::tempdir().expect("tempdir");
        let log_file = tmp.path().join("deaths.jsonl");

        let opts_no_eval = DeathLogOptions {
            build_input: spec_path.clone(),
            damage_type: DeathDamageType::Bleed,
            kind: DeathDamageKind::Dot,
            source: "Map Boss".to_string(),
            area_mods: vec!["Less recovery".to_string()],
            notes: Some("stood in bleed".to_string()),
            profile: None,
            milestone: None,
            slug: Some("projection-test".to_string()),
            audit_file: None,
            log_file: Some(log_file.clone()),
            no_eval: true,
        };
        let prep_no_eval = prepare_death_log(&paths, &opts_no_eval).expect("prepare no_eval");
        assert!(!prep_no_eval.needs_live_worker());
        let rep1 = finish_death_log(
            &paths,
            None,
            &opts_no_eval,
            prep_no_eval,
            &DeathLogResources::default(),
        )
        .expect("finish first death");

        let mut opts_live = opts_no_eval.clone();
        opts_live.no_eval = false;
        opts_live.damage_type = DeathDamageType::Fire;
        opts_live.kind = DeathDamageKind::Hit;
        let prep_live = prepare_death_log(&paths, &opts_live).expect("prepare live");
        assert!(prep_live.needs_live_worker());

        let rep2 = finish_death_log(
            &paths,
            None,
            &opts_live,
            prep_live,
            &DeathLogResources::default(),
        )
        .expect("finish second death");

        let full_entries: Vec<DeathLogEntry> =
            read_death_entries(&log_file).expect("read full death entries");
        assert_eq!(full_entries.len(), 2);
        let expected = summarize_death_history(&full_entries);
        let projected = summarize_death_history_from_path(&log_file).expect("projected summary");
        assert_eq!(projected, expected);
        assert_eq!(rep2.history, expected);
        assert_eq!(rep1.history.total_deaths, 1);
    }
}
