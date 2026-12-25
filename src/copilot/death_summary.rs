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
    const RULES: &[(&str, bool, bool, &[&str])] = &[
        (
            "resist/curse pressure",
            true,
            false,
            &[
                "minus max",
                "-max",
                "maximum resistance",
                "exposure",
                "elemental weakness",
                "ele weakness",
                "vulnerability",
                "penetrat",
                "curse",
            ],
        ),
        (
            "recovery penalty",
            false,
            true,
            &[
                "less recovery",
                "reduced recovery",
                "cannot regenerate",
                "no regen",
                "cannot leech",
            ],
        ),
        ("crit spike multiplier", false, false, &["critical", "crit"]),
        (
            "added enemy damage scaling",
            false,
            false,
            &[
                "extra physical",
                "extra fire",
                "extra cold",
                "extra lightning",
                "extra chaos",
                "extra damage",
                "as extra",
            ],
        ),
        (
            "defence reduction",
            false,
            false,
            &["less armour", "less evasion", "less block", "reduced block"],
        ),
    ];
    let mut resist_pressure = false;
    let mut recovery_pressure = false;
    let mut factors = Vec::new();
    for m in area_mods {
        let l = m.to_ascii_lowercase();
        for &(label, sets_res, sets_rec, needles) in RULES {
            if needles.iter().any(|n| l.contains(n)) {
                resist_pressure |= sets_res;
                recovery_pressure |= sets_rec;
                factors.push(format!("{label}: '{m}'"));
            }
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
    let mut summary = DeathHistorySummary::default();
    for (idx, line) in BufReader::new(file).lines().enumerate() {
        let line =
            line.with_context(|| format!("failed to read death log {}", log_path.display()))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: DeathSummaryRow = serde_json::from_str(trimmed).with_context(|| {
            format!("invalid JSONL record at {}:{}", log_path.display(), idx + 1)
        })?;
        let primary = parsed
            .implicated_floors
            .into_iter()
            .filter(|f| f.relevance == FloorRelevance::Primary)
            .map(|f| f.floor_key);
        summary.record(parsed.damage_type, parsed.kind, primary);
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
        let resources = DeathLogResources::default();
        let prep_no_eval =
            prepare_death_log(&paths, &opts_no_eval, &resources).expect("prepare no_eval");
        assert!(!prep_no_eval.needs_live_worker);
        let rep1 = finish_death_log(&paths, None, &opts_no_eval, prep_no_eval, &resources, false)
            .expect("finish first death");

        let mut opts_live = opts_no_eval.clone();
        opts_live.no_eval = false;
        opts_live.damage_type = DeathDamageType::Fire;
        opts_live.kind = DeathDamageKind::Hit;
        let prep_live = prepare_death_log(&paths, &opts_live, &resources).expect("prepare live");
        assert!(prep_live.needs_live_worker);

        let rep2 = finish_death_log(&paths, None, &opts_live, prep_live, &resources, false)
            .expect("finish second death");

        let full_entries: Vec<DeathLogEntry> =
            read_death_entries(&log_file).expect("read full death entries");
        assert_eq!(full_entries.len(), 2);
        let mut expected = DeathHistorySummary::default();
        for e in &full_entries {
            let primary = e
                .implicated_floors
                .iter()
                .filter(|f| f.relevance == FloorRelevance::Primary)
                .map(|f| f.floor_key.clone());
            expected.record(e.damage_type, e.kind, primary);
        }
        let projected = summarize_death_history_from_path(&log_file).expect("projected summary");
        assert_eq!(projected, expected);
        assert_eq!(rep2.history, expected);
        assert_eq!(rep1.history.total_deaths, 1);
    }
}
