use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use serde::{Deserialize, Serialize};

use crate::config::WorkspacePaths;
use crate::eval::{
    InputFormat, UpstreamPins, resolve_build_input_in_workspace, try_resolve_raw_xml_fast,
};
use crate::pob::{EvalOutput, HelloFrame, OutputScalar, PobSupervisor, SkillDpsEntry};

/// Relative tolerance for 6 significant figures (§7 Milestone 1 Parity).
pub const PARITY_REL_TOL: f64 = 1e-6;
/// Absolute floor for near-zero values.
pub const PARITY_ABS_TOL: f64 = 1e-9;

/// Nested `childStat` PlayerStat names emitted by `Build.lua:1208` from `BuildDisplayStats.lua:146-147`
/// (`mainOutput.MainHand.Accuracy` / `mainOutput.OffHand.Accuracy`) which live inside nested tables
/// rather than top-level `mainOutput` scalars.
const NESTED_PLAYER_STATS: &[&str] = &["MainHandAccuracy", "OffHandAccuracy"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputKeyInfo {
    pub value_type: String,
    pub always_present: bool,
    pub present_in: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardrailKeyGroups {
    pub pass4_survivability: Vec<String>,
    pub pass5_resources: Vec<String>,
    pub offence_and_optimizer: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputKeysManifest {
    pub schema_version: u32,
    pub upstream: UpstreamPins,
    pub pob2_version: String,
    pub tree_version: String,
    pub evaluations: Vec<String>,
    pub total_keys: usize,
    pub common_keys_count: usize,
    pub guardrail_keys: GuardrailKeyGroups,
    pub keys: BTreeMap<String, OutputKeyInfo>,
}

impl OutputKeysManifest {
    pub fn load_from_file(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read output keys manifest {}", path.display()))?;
        serde_json::from_str(&text)
            .with_context(|| format!("failed to parse output keys manifest {}", path.display()))
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.keys.contains_key(key)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverageSummary {
    pub total_passives: usize,
    pub passive_issues: usize,
    pub total_items: usize,
    pub item_issues: usize,
    pub total_gems: usize,
    pub gem_issues: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FixtureSnapshot {
    pub fixture: String,
    pub input_format: InputFormat,
    pub milestone: Option<String>,
    pub upstream: UpstreamPins,
    pub pob2_version: String,
    pub tree_version: String,
    pub weapon_set: u8,
    pub main_socket_group: usize,
    pub outputs: BTreeMap<String, OutputScalar>,
    #[serde(default)]
    pub non_finite_outputs: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_dps: Option<Vec<SkillDpsEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minion_outputs: Option<BTreeMap<String, OutputScalar>>,
    pub coverage_summary: CoverageSummary,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    Changed,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputDiff {
    pub key: String,
    pub kind: DiffKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rel_delta: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerStatMismatch {
    pub stat: String,
    pub embedded_value: String,
    pub worker_value: Option<String>,
    pub rel_delta: Option<f64>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerStatParityReport {
    pub ok: bool,
    pub total_embedded: usize,
    pub checked: usize,
    pub skipped_nested: Vec<String>,
    pub mismatches: Vec<PlayerStatMismatch>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaselineStatus {
    Matched,
    Updated,
    Missing,
    Drifted,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FixtureRegressResult {
    pub fixture: String,
    pub input_format: Option<InputFormat>,
    pub ok: bool,
    pub baseline_path: String,
    pub baseline_status: BaselineStatus,
    pub baseline_pob2_rev: Option<String>,
    pub load_ms: u64,
    pub eval_ms: u64,
    pub output_key_count: usize,
    pub diffs: Vec<OutputDiff>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player_stat_parity: Option<PlayerStatParityReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minion_stat_parity: Option<PlayerStatParityReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegressReport {
    pub ok: bool,
    pub updated_baselines: bool,
    pub fixtures_dir: String,
    pub upstream: UpstreamPins,
    pub worker: HelloFrame,
    pub total_fixtures: usize,
    pub passed_fixtures: usize,
    pub failed_fixtures: usize,
    pub fixtures: Vec<FixtureRegressResult>,
}

#[derive(Debug, Clone)]
pub struct RegressOptions {
    pub fixtures_dir: Option<PathBuf>,
    pub update_baseline: bool,
    pub boot_timeout: Duration,
    pub request_timeout: Duration,
}

impl Default for RegressOptions {
    fn default() -> Self {
        Self {
            fixtures_dir: None,
            update_baseline: false,
            boot_timeout: Duration::from_secs(30),
            request_timeout: Duration::from_secs(30),
        }
    }
}

/// Build an [`OutputKeysManifest`] from a set of named `(label, EvalOutput)` runs.
pub fn build_output_keys_manifest(
    upstream: UpstreamPins,
    worker: &HelloFrame,
    runs: &[(&str, &EvalOutput)],
) -> OutputKeysManifest {
    let mut keys: BTreeMap<String, OutputKeyInfo> = BTreeMap::new();
    let total_runs = runs.len();

    for &(label, eval) in runs {
        for (k, v) in &eval.outputs {
            let vtype = match v {
                OutputScalar::Bool(_) => "bool",
                OutputScalar::Number(_) => "number",
                OutputScalar::String(_) => "string",
            };
            let entry = keys.entry(k.clone()).or_insert_with(|| OutputKeyInfo {
                value_type: vtype.to_string(),
                always_present: false,
                present_in: Vec::new(),
            });
            if !entry.present_in.iter().any(|s| s == label) {
                entry.present_in.push(label.to_string());
            }
        }
        for k in eval.non_finite_outputs.keys() {
            let entry = keys.entry(k.clone()).or_insert_with(|| OutputKeyInfo {
                value_type: "number".to_string(),
                always_present: false,
                present_in: Vec::new(),
            });
            if !entry.present_in.iter().any(|s| s == label) {
                entry.present_in.push(label.to_string());
            }
        }
    }

    let mut common_keys_count = 0usize;
    for info in keys.values_mut() {
        info.always_present = total_runs > 0 && info.present_in.len() == total_runs;
        if info.always_present {
            common_keys_count += 1;
        }
    }

    let pass4 = [
        "PhysicalMaximumHitTaken",
        "FireMaximumHitTaken",
        "ColdMaximumHitTaken",
        "LightningMaximumHitTaken",
        "ChaosMaximumHitTaken",
        "FireResist",
        "ColdResist",
        "LightningResist",
        "ChaosResist",
        "FireResistOverCap",
        "ColdResistOverCap",
        "LightningResistOverCap",
        "ChaosResistOverCap",
        "MissingFireResist",
        "MissingColdResist",
        "MissingLightningResist",
        "MissingChaosResist",
        "PhysicalEnemyDamage",
        "FireEnemyDamage",
        "ColdEnemyDamage",
        "LightningEnemyDamage",
        "ChaosEnemyDamage",
        "TotalEHP",
        "Life",
        "EnergyShield",
        "Armour",
        "Evasion",
        "LifeRegenRecovery",
        "EnergyShieldRegenRecovery",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();

    let pass5 = [
        "Spirit",
        "SpiritUnreserved",
        "Mana",
        "ManaUnreserved",
        "Str",
        "Dex",
        "Int",
        "ReqStr",
        "ReqDex",
        "ReqInt",
        "ManaPerSecondCost",
        "ManaRegenRecovery",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();

    let offence = [
        "FullDPS",
        "CombinedDPS",
        "TotalDPS",
        "TotalDotDPS",
        "AverageDamage",
        "Speed",
        "CritChance",
        "CritMultiplier",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();

    OutputKeysManifest {
        schema_version: 1,
        upstream,
        pob2_version: worker.pob2_version.clone(),
        tree_version: worker.tree_version.clone(),
        evaluations: runs.iter().map(|(l, _)| (*l).to_string()).collect(),
        total_keys: keys.len(),
        common_keys_count,
        guardrail_keys: GuardrailKeyGroups {
            pass4_survivability: pass4,
            pass5_resources: pass5,
            offence_and_optimizer: offence,
        },
        keys,
    }
}

/// Returns true if two finite/non-finite floating-point numbers agree to 6 significant figures.
pub fn values_match_6_sig_figs(actual: f64, expected: f64) -> bool {
    if actual.is_nan() && expected.is_nan() {
        return true;
    }
    if actual.is_infinite() || expected.is_infinite() {
        return actual.is_infinite()
            && expected.is_infinite()
            && actual.is_sign_positive() == expected.is_sign_positive();
    }
    let diff = (actual - expected).abs();
    let scale = actual.abs().max(expected.abs());
    let tol = (scale * PARITY_REL_TOL).max(PARITY_ABS_TOL);
    diff <= tol
}

/// Extract embedded `<PlayerStat stat="..." value="..."/>` elements from `<Build>` inside a
/// desktop or `SaveDB` PoB2 XML document.
pub fn parse_embedded_player_stats(xml: &str) -> Result<BTreeMap<String, String>> {
    parse_embedded_build_stats_inner(xml, true, false).map(|(player, _)| player)
}

/// Extract embedded `<MinionStat stat="..." value="..."/>` elements from `<Build>` inside a
/// desktop or `SaveDB` PoB2 XML document (`Modules/Build.lua:1244-1253`).
pub fn parse_embedded_minion_stats(xml: &str) -> Result<BTreeMap<String, String>> {
    parse_embedded_build_stats_inner(xml, false, true).map(|(_, minion)| minion)
}

/// Extract both `<PlayerStat>` and `<MinionStat>` from `<Build>` in a single XML pass,
/// stopping immediately once `</Build>` closes.
pub fn parse_embedded_build_stats_both(
    xml: &str,
) -> Result<(BTreeMap<String, String>, BTreeMap<String, String>)> {
    parse_embedded_build_stats_inner(xml, true, true)
}

fn parse_embedded_build_stats_inner(
    xml: &str,
    want_player: bool,
    want_minion: bool,
) -> Result<(BTreeMap<String, String>, BTreeMap<String, String>)> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut player_stats = BTreeMap::new();
    let mut minion_stats = BTreeMap::new();
    let mut in_build = false;
    let mut depth_in_build: usize = 0;
    let mut buf = Vec::with_capacity(256);

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let name = e.name();
                let tag = std::str::from_utf8(name.as_ref())
                    .context("invalid UTF-8 XML tag while reading embedded Build stats")?;
                if tag == "Build" && !in_build {
                    in_build = true;
                    depth_in_build = 1;
                } else if in_build {
                    depth_in_build += 1;
                    if want_player && tag == "PlayerStat" {
                        extract_player_stat_attrs(e, &reader, &mut player_stats)?;
                    } else if want_minion && tag == "MinionStat" {
                        extract_player_stat_attrs(e, &reader, &mut minion_stats)?;
                    }
                }
            }
            Ok(Event::Empty(ref e)) => {
                if in_build {
                    let name = e.name();
                    let tag = std::str::from_utf8(name.as_ref())
                        .context("invalid UTF-8 XML tag while reading embedded Build stats")?;
                    if want_player && tag == "PlayerStat" {
                        extract_player_stat_attrs(e, &reader, &mut player_stats)?;
                    } else if want_minion && tag == "MinionStat" {
                        extract_player_stat_attrs(e, &reader, &mut minion_stats)?;
                    }
                }
            }
            Ok(Event::End(_)) => {
                if in_build {
                    depth_in_build = depth_in_build.saturating_sub(1);
                    if depth_in_build == 0 {
                        break;
                    }
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(err) => {
                bail!("XML parse error while reading embedded Build stats: {err}");
            }
        }
        buf.clear();
    }

    Ok((player_stats, minion_stats))
}

fn extract_player_stat_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    out: &mut BTreeMap<String, String>,
) -> Result<()> {
    let mut stat_name: Option<String> = None;
    let mut stat_val: Option<String> = None;
    let decoder = reader.decoder();
    for attr in e.attributes() {
        let attr = attr.context("failed to read PlayerStat XML attribute")?;
        let key = std::str::from_utf8(attr.key.as_ref()).context("invalid UTF-8 attr key")?;
        match key {
            "stat" => {
                stat_name = Some(
                    attr.decode_and_unescape_value(decoder)
                        .context("invalid PlayerStat attr value")?
                        .into_owned(),
                );
            }
            "value" => {
                stat_val = Some(
                    attr.decode_and_unescape_value(decoder)
                        .context("invalid PlayerStat attr value")?
                        .into_owned(),
                );
            }
            _ => {}
        }
    }
    if let (Some(name), Some(val)) = (stat_name, stat_val)
        && !name.is_empty()
    {
        out.insert(name, val);
    }
    Ok(())
}

/// Compare embedded `<PlayerStat>` values from a PoB2 XML fixture against worker `EvalOutput`
/// values to 6 significant figures (§7 Milestone 1 Parity).
pub fn verify_player_stat_parity(
    embedded: &BTreeMap<String, String>,
    eval: &EvalOutput,
) -> PlayerStatParityReport {
    verify_stat_map_parity(
        embedded,
        Some(&eval.outputs),
        Some(&eval.non_finite_outputs),
        NESTED_PLAYER_STATS,
        "embedded PlayerStat key missing from worker mainOutput",
    )
}

/// Compare embedded `<MinionStat>` values from a PoB2 XML fixture against worker
/// `EvalOutput.minion_outputs` values to 6 significant figures (`docs/AUDIT.md` M4).
pub fn verify_minion_stat_parity(
    embedded: &BTreeMap<String, String>,
    eval: &EvalOutput,
) -> PlayerStatParityReport {
    verify_stat_map_parity(
        embedded,
        eval.minion_outputs.as_ref(),
        None,
        &[],
        "embedded MinionStat key missing from worker minion_outputs",
    )
}

fn verify_stat_map_parity(
    embedded: &BTreeMap<String, String>,
    outputs: Option<&BTreeMap<String, OutputScalar>>,
    non_finite_outputs: Option<&BTreeMap<String, String>>,
    skipped_keys: &[&str],
    missing_reason: &str,
) -> PlayerStatParityReport {
    let mut checked = 0usize;
    let mut skipped_nested = Vec::new();
    let mut mismatches = Vec::new();

    for (stat, raw_expected) in embedded {
        if let Some(actual_scalar) = outputs.and_then(|m| m.get(stat)) {
            checked += 1;
            match actual_scalar {
                OutputScalar::Number(actual_num) => {
                    match parse_lua_number(raw_expected) {
                        Some(expected_num) => {
                            if !values_match_6_sig_figs(*actual_num, expected_num) {
                                let scale = actual_num.abs().max(expected_num.abs());
                                let rel = if scale > 0.0 {
                                    Some((actual_num - expected_num).abs() / scale)
                                } else {
                                    Some(0.0)
                                };
                                mismatches.push(PlayerStatMismatch {
                                    stat: stat.clone(),
                                    embedded_value: raw_expected.clone(),
                                    worker_value: Some(actual_num.to_string()),
                                    rel_delta: rel,
                                    reason: "numeric value differs beyond 6 significant figures"
                                        .to_string(),
                                });
                            }
                        }
                        None => {
                            mismatches.push(PlayerStatMismatch {
                            stat: stat.clone(),
                            embedded_value: raw_expected.clone(),
                            worker_value: Some(actual_num.to_string()),
                            rel_delta: None,
                            reason: "embedded stat value is not numeric while worker output is numeric".to_string(),
                        });
                        }
                    }
                }
                OutputScalar::Bool(actual_bool) => {
                    let expected_bool = raw_expected.eq_ignore_ascii_case("true");
                    if !raw_expected.eq_ignore_ascii_case("true")
                        && !raw_expected.eq_ignore_ascii_case("false")
                    {
                        mismatches.push(PlayerStatMismatch {
                            stat: stat.clone(),
                            embedded_value: raw_expected.clone(),
                            worker_value: Some(actual_bool.to_string()),
                            rel_delta: None,
                            reason: "type mismatch (expected bool)".to_string(),
                        });
                    } else if *actual_bool != expected_bool {
                        mismatches.push(PlayerStatMismatch {
                            stat: stat.clone(),
                            embedded_value: raw_expected.clone(),
                            worker_value: Some(actual_bool.to_string()),
                            rel_delta: None,
                            reason: "boolean value mismatch".to_string(),
                        });
                    }
                }
                OutputScalar::String(actual_str) => {
                    if actual_str != raw_expected {
                        mismatches.push(PlayerStatMismatch {
                            stat: stat.clone(),
                            embedded_value: raw_expected.clone(),
                            worker_value: Some(actual_str.clone()),
                            rel_delta: None,
                            reason: "string value mismatch".to_string(),
                        });
                    }
                }
            }
        } else if let Some(actual_nf) = non_finite_outputs.and_then(|m| m.get(stat)) {
            checked += 1;
            let expected_nf = parse_lua_number(raw_expected);
            let actual_num = match actual_nf.as_str() {
                "inf" => Some(f64::INFINITY),
                "-inf" => Some(f64::NEG_INFINITY),
                "nan" => Some(f64::NAN),
                _ => None,
            };
            let matches = match (actual_num, expected_nf) {
                (Some(a), Some(e)) => values_match_6_sig_figs(a, e),
                _ => false,
            };
            if !matches {
                mismatches.push(PlayerStatMismatch {
                    stat: stat.clone(),
                    embedded_value: raw_expected.clone(),
                    worker_value: Some(actual_nf.clone()),
                    rel_delta: None,
                    reason: "non-finite value mismatch".to_string(),
                });
            }
        } else if skipped_keys.contains(&stat.as_str()) {
            skipped_nested.push(stat.clone());
        } else {
            mismatches.push(PlayerStatMismatch {
                stat: stat.clone(),
                embedded_value: raw_expected.clone(),
                worker_value: None,
                rel_delta: None,
                reason: missing_reason.to_string(),
            });
        }
    }

    PlayerStatParityReport {
        ok: mismatches.is_empty(),
        total_embedded: embedded.len(),
        checked,
        skipped_nested,
        mismatches,
    }
}

fn parse_lua_number(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if let Ok(v) = s.parse::<f64>() {
        return Some(v);
    }
    match s.to_ascii_lowercase().as_str() {
        "inf" | "+inf" | "1.#inf" | "infinity" => Some(f64::INFINITY),
        "-inf" | "-1.#inf" | "-infinity" => Some(f64::NEG_INFINITY),
        "nan" | "-nan" | "1.#ind" | "-1.#ind" | "1.#qnan" => Some(f64::NAN),
        _ => None,
    }
}

/// Diff two [`FixtureSnapshot`]s across `weapon_set`, `main_socket_group`, finite scalar outputs,
/// non-finite outputs, `skill_dps`, and `minion_outputs` (`docs/AUDIT.md` M4).
pub fn diff_snapshots(expected: &FixtureSnapshot, actual: &FixtureSnapshot) -> Vec<OutputDiff> {
    let mut diffs = Vec::new();

    if expected.weapon_set != actual.weapon_set {
        diffs.push(OutputDiff {
            key: "$weapon_set".to_string(),
            kind: DiffKind::Changed,
            expected: Some(expected.weapon_set.to_string()),
            actual: Some(actual.weapon_set.to_string()),
            rel_delta: None,
        });
    }
    if expected.main_socket_group != actual.main_socket_group {
        diffs.push(OutputDiff {
            key: "$main_socket_group".to_string(),
            kind: DiffKind::Changed,
            expected: Some(expected.main_socket_group.to_string()),
            actual: Some(actual.main_socket_group.to_string()),
            rel_delta: None,
        });
    }

    for (key, exp_val) in &expected.outputs {
        match actual.outputs.get(key) {
            None => {
                if let Some(act_nf) = actual.non_finite_outputs.get(key) {
                    diffs.push(OutputDiff {
                        key: key.clone(),
                        kind: DiffKind::Changed,
                        expected: Some(format_scalar(exp_val)),
                        actual: Some(act_nf.clone()),
                        rel_delta: None,
                    });
                } else {
                    diffs.push(OutputDiff {
                        key: key.clone(),
                        kind: DiffKind::Removed,
                        expected: Some(format_scalar(exp_val)),
                        actual: None,
                        rel_delta: None,
                    });
                }
            }
            Some(act_val) => {
                if let Some(diff) = compare_scalars(key, exp_val, act_val) {
                    diffs.push(diff);
                }
            }
        }
    }

    for (key, act_val) in &actual.outputs {
        if !expected.outputs.contains_key(key) && !expected.non_finite_outputs.contains_key(key) {
            diffs.push(OutputDiff {
                key: key.clone(),
                kind: DiffKind::Added,
                expected: None,
                actual: Some(format_scalar(act_val)),
                rel_delta: None,
            });
        }
    }

    for (key, exp_nf) in &expected.non_finite_outputs {
        match actual.non_finite_outputs.get(key) {
            Some(act_nf) if act_nf == exp_nf => {}
            Some(act_nf) => diffs.push(OutputDiff {
                key: key.clone(),
                kind: DiffKind::Changed,
                expected: Some(exp_nf.clone()),
                actual: Some(act_nf.clone()),
                rel_delta: None,
            }),
            None => {
                if let Some(act_val) = actual.outputs.get(key) {
                    diffs.push(OutputDiff {
                        key: key.clone(),
                        kind: DiffKind::Changed,
                        expected: Some(exp_nf.clone()),
                        actual: Some(format_scalar(act_val)),
                        rel_delta: None,
                    });
                } else {
                    diffs.push(OutputDiff {
                        key: key.clone(),
                        kind: DiffKind::Removed,
                        expected: Some(exp_nf.clone()),
                        actual: None,
                        rel_delta: None,
                    });
                }
            }
        }
    }

    for (key, act_nf) in &actual.non_finite_outputs {
        if !expected.non_finite_outputs.contains_key(key) && !expected.outputs.contains_key(key) {
            diffs.push(OutputDiff {
                key: key.clone(),
                kind: DiffKind::Added,
                expected: None,
                actual: Some(act_nf.clone()),
                rel_delta: None,
            });
        }
    }

    if let Some(exp_skills) = expected.skill_dps.as_deref() {
        let act_skills = actual.skill_dps.as_deref().unwrap_or(&[]);
        diff_skill_dps(exp_skills, act_skills, &mut diffs);
    }

    diff_minion_outputs(
        expected.minion_outputs.as_ref(),
        actual.minion_outputs.as_ref(),
        &mut diffs,
    );

    diffs.sort_by(|a, b| a.key.cmp(&b.key));
    diffs
}

fn diff_skill_dps(
    expected: &[SkillDpsEntry],
    actual: &[SkillDpsEntry],
    diffs: &mut Vec<OutputDiff>,
) {
    let max_len = expected.len().max(actual.len());
    for idx in 0..max_len {
        match (expected.get(idx), actual.get(idx)) {
            (Some(e), None) => diffs.push(OutputDiff {
                key: format!("skill_dps[{idx}]"),
                kind: DiffKind::Removed,
                expected: Some(format_skill_dps_entry(e)),
                actual: None,
                rel_delta: None,
            }),
            (None, Some(a)) => diffs.push(OutputDiff {
                key: format!("skill_dps[{idx}]"),
                kind: DiffKind::Added,
                expected: None,
                actual: Some(format_skill_dps_entry(a)),
                rel_delta: None,
            }),
            (Some(e), Some(a)) => {
                if e.name != a.name {
                    diffs.push(OutputDiff {
                        key: format!("skill_dps[{idx}].name"),
                        kind: DiffKind::Changed,
                        expected: Some(e.name.clone()),
                        actual: Some(a.name.clone()),
                        rel_delta: None,
                    });
                }
                if !values_match_6_sig_figs(a.dps, e.dps) {
                    let scale = a.dps.abs().max(e.dps.abs());
                    let rel = if scale > 0.0 {
                        Some((a.dps - e.dps).abs() / scale)
                    } else {
                        Some(0.0)
                    };
                    diffs.push(OutputDiff {
                        key: format!("skill_dps[{idx}].dps"),
                        kind: DiffKind::Changed,
                        expected: Some(e.dps.to_string()),
                        actual: Some(a.dps.to_string()),
                        rel_delta: rel,
                    });
                }
                if !values_match_6_sig_figs(a.count, e.count) {
                    let scale = a.count.abs().max(e.count.abs());
                    let rel = if scale > 0.0 {
                        Some((a.count - e.count).abs() / scale)
                    } else {
                        Some(0.0)
                    };
                    diffs.push(OutputDiff {
                        key: format!("skill_dps[{idx}].count"),
                        kind: DiffKind::Changed,
                        expected: Some(e.count.to_string()),
                        actual: Some(a.count.to_string()),
                        rel_delta: rel,
                    });
                }
                if e.trigger != a.trigger {
                    diffs.push(OutputDiff {
                        key: format!("skill_dps[{idx}].trigger"),
                        kind: DiffKind::Changed,
                        expected: e.trigger.clone(),
                        actual: a.trigger.clone(),
                        rel_delta: None,
                    });
                }
                if e.skill_part != a.skill_part {
                    diffs.push(OutputDiff {
                        key: format!("skill_dps[{idx}].skill_part"),
                        kind: DiffKind::Changed,
                        expected: e.skill_part.clone(),
                        actual: a.skill_part.clone(),
                        rel_delta: None,
                    });
                }
                if e.source != a.source {
                    diffs.push(OutputDiff {
                        key: format!("skill_dps[{idx}].source"),
                        kind: DiffKind::Changed,
                        expected: e.source.clone(),
                        actual: a.source.clone(),
                        rel_delta: None,
                    });
                }
            }
            (None, None) => {}
        }
    }
}

fn format_skill_dps_entry(e: &SkillDpsEntry) -> String {
    format!("{} (dps={}, count={})", e.name, e.dps, e.count)
}

fn diff_minion_outputs(
    expected: Option<&BTreeMap<String, OutputScalar>>,
    actual: Option<&BTreeMap<String, OutputScalar>>,
    diffs: &mut Vec<OutputDiff>,
) {
    match (expected, actual) {
        (None, None) => {}
        (Some(exp_m), None) => {
            if exp_m.is_empty() {
                diffs.push(OutputDiff {
                    key: "minion".to_string(),
                    kind: DiffKind::Removed,
                    expected: Some("{}".to_string()),
                    actual: None,
                    rel_delta: None,
                });
            } else {
                for (k, v) in exp_m {
                    diffs.push(OutputDiff {
                        key: format!("minion.{k}"),
                        kind: DiffKind::Removed,
                        expected: Some(format_scalar(v)),
                        actual: None,
                        rel_delta: None,
                    });
                }
            }
        }
        (None, Some(act_m)) => {
            if act_m.is_empty() {
                diffs.push(OutputDiff {
                    key: "minion".to_string(),
                    kind: DiffKind::Added,
                    expected: None,
                    actual: Some("{}".to_string()),
                    rel_delta: None,
                });
            } else {
                for (k, v) in act_m {
                    diffs.push(OutputDiff {
                        key: format!("minion.{k}"),
                        kind: DiffKind::Added,
                        expected: None,
                        actual: Some(format_scalar(v)),
                        rel_delta: None,
                    });
                }
            }
        }
        (Some(exp_m), Some(act_m)) => {
            for (k, exp_v) in exp_m {
                let key = format!("minion.{k}");
                match act_m.get(k) {
                    None => diffs.push(OutputDiff {
                        key,
                        kind: DiffKind::Removed,
                        expected: Some(format_scalar(exp_v)),
                        actual: None,
                        rel_delta: None,
                    }),
                    Some(act_v) => {
                        if let Some(diff) = compare_scalars(&key, exp_v, act_v) {
                            diffs.push(diff);
                        }
                    }
                }
            }
            for (k, act_v) in act_m {
                if !exp_m.contains_key(k) {
                    diffs.push(OutputDiff {
                        key: format!("minion.{k}"),
                        kind: DiffKind::Added,
                        expected: None,
                        actual: Some(format_scalar(act_v)),
                        rel_delta: None,
                    });
                }
            }
        }
    }
}

fn compare_scalars(
    key: &str,
    expected: &OutputScalar,
    actual: &OutputScalar,
) -> Option<OutputDiff> {
    match (expected, actual) {
        (OutputScalar::Number(e), OutputScalar::Number(a)) => {
            if values_match_6_sig_figs(*a, *e) {
                None
            } else {
                let scale = a.abs().max(e.abs());
                let rel = if scale > 0.0 {
                    Some((a - e).abs() / scale)
                } else {
                    Some(0.0)
                };
                Some(OutputDiff {
                    key: key.to_string(),
                    kind: DiffKind::Changed,
                    expected: Some(e.to_string()),
                    actual: Some(a.to_string()),
                    rel_delta: rel,
                })
            }
        }
        (OutputScalar::Bool(e), OutputScalar::Bool(a)) if e == a => None,
        (OutputScalar::String(e), OutputScalar::String(a)) if e == a => None,
        _ => Some(OutputDiff {
            key: key.to_string(),
            kind: DiffKind::Changed,
            expected: Some(format_scalar(expected)),
            actual: Some(format_scalar(actual)),
            rel_delta: None,
        }),
    }
}

fn format_scalar(s: &OutputScalar) -> String {
    match s {
        OutputScalar::Bool(b) => b.to_string(),
        OutputScalar::Number(n) => n.to_string(),
        OutputScalar::String(st) => st.clone(),
    }
}

/// Discover regression fixture files (`*.toml`, `*.json`, `*.xml`) in `fixtures_dir` in sorted order.
pub fn discover_fixtures(fixtures_dir: &Path) -> Result<Vec<PathBuf>> {
    if !fixtures_dir.is_dir() {
        bail!(
            "regression fixtures directory does not exist: {}",
            fixtures_dir.display()
        );
    }

    let mut files = Vec::new();
    for entry in fs::read_dir(fixtures_dir)
        .with_context(|| format!("failed to read fixtures dir {}", fixtures_dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.ends_with(".snapshot.json") {
            continue;
        }
        if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("toml" | "json" | "xml")
        ) {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Run the regression suite across every fixture in `tests/fixtures/regress/` (or a custom directory)
/// using a single persistent [`PobSupervisor`].
pub fn run_regress(paths: &WorkspacePaths, opts: &RegressOptions) -> Result<RegressReport> {
    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);

    let fixtures_dir = opts
        .fixtures_dir
        .clone()
        .unwrap_or_else(|| paths.root.join("tests").join("fixtures").join("regress"));
    let snapshots_dir = fixtures_dir.join("snapshots");

    let fixture_paths = discover_fixtures(&fixtures_dir)?;
    if fixture_paths.is_empty() {
        bail!(
            "no regression fixtures (*.toml, *.json, *.xml) found in {}",
            fixtures_dir.display()
        );
    }

    let mut sup = PobSupervisor::new(paths.clone(), opts.boot_timeout, opts.request_timeout)?;
    let worker = sup
        .boot_info()
        .map(|b| b.hello.clone())
        .unwrap_or(HelloFrame {
            event: "hello".to_string(),
            tree_version: String::new(),
            luajit_version: String::new(),
            pob2_version: String::new(),
        });

    let mut results = Vec::with_capacity(fixture_paths.len());
    for path in &fixture_paths {
        let res = evaluate_regression_fixture(
            paths,
            &mut sup,
            path,
            &snapshots_dir,
            &upstream,
            &worker,
            opts.update_baseline,
        );
        results.push(res);
    }

    let _ = sup.shutdown();

    let total_fixtures = results.len();
    let passed_fixtures = results.iter().filter(|r| r.ok).count();
    let failed_fixtures = total_fixtures - passed_fixtures;

    Ok(RegressReport {
        ok: failed_fixtures == 0,
        updated_baselines: opts.update_baseline,
        fixtures_dir: fixtures_dir.display().to_string(),
        upstream,
        worker,
        total_fixtures,
        passed_fixtures,
        failed_fixtures,
        fixtures: results,
    })
}

fn evaluate_regression_fixture(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    fixture_path: &Path,
    snapshots_dir: &Path,
    upstream: &UpstreamPins,
    worker: &HelloFrame,
    update_baseline: bool,
) -> FixtureRegressResult {
    let fixture_name = fixture_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    let baseline_path = snapshots_dir.join(format!("{fixture_name}.json"));
    let baseline_path_str = baseline_path.display().to_string();

    let fixture_str = fixture_path.display().to_string();
    let resolved = match try_resolve_raw_xml_fast(&fixture_str).and_then(|opt| match opt {
        Some(r) => Ok(r),
        None => resolve_build_input_in_workspace(&fixture_str, None, Some(paths)),
    }) {
        Ok(r) => r,
        Err(err) => {
            return FixtureRegressResult {
                fixture: fixture_name,
                input_format: None,
                ok: false,
                baseline_path: baseline_path_str,
                baseline_status: BaselineStatus::Error,
                baseline_pob2_rev: None,
                load_ms: 0,
                eval_ms: 0,
                output_key_count: 0,
                diffs: Vec::new(),
                player_stat_parity: None,
                minion_stat_parity: None,
                error: Some(format!("{err:#}")),
            };
        }
    };

    let load_start = Instant::now();
    if let Err(err) = sup.load_xml(&resolved.xml) {
        return FixtureRegressResult {
            fixture: fixture_name,
            input_format: Some(resolved.format),
            ok: false,
            baseline_path: baseline_path_str,
            baseline_status: BaselineStatus::Error,
            baseline_pob2_rev: None,
            load_ms: load_start.elapsed().as_millis() as u64,
            eval_ms: 0,
            output_key_count: 0,
            diffs: Vec::new(),
            player_stat_parity: None,
            minion_stat_parity: None,
            error: Some(err.to_string()),
        };
    }
    let load_ms = load_start.elapsed().as_millis() as u64;

    let eval_start = Instant::now();
    let eval = match sup.eval(None, None) {
        Ok(e) => e,
        Err(err) => {
            return FixtureRegressResult {
                fixture: fixture_name,
                input_format: Some(resolved.format),
                ok: false,
                baseline_path: baseline_path_str,
                baseline_status: BaselineStatus::Error,
                baseline_pob2_rev: None,
                load_ms,
                eval_ms: eval_start.elapsed().as_millis() as u64,
                output_key_count: 0,
                diffs: Vec::new(),
                player_stat_parity: None,
                minion_stat_parity: None,
                error: Some(err.to_string()),
            };
        }
    };
    let eval_ms = eval_start.elapsed().as_millis() as u64;
    let output_key_count = eval.outputs.len();

    let (player_stat_parity, minion_stat_parity) = if resolved.format == InputFormat::Pob2Xml {
        match parse_embedded_build_stats_both(&resolved.xml) {
            Ok((player_emb, minion_emb)) => (
                (!player_emb.is_empty()).then(|| verify_player_stat_parity(&player_emb, &eval)),
                (!minion_emb.is_empty()).then(|| verify_minion_stat_parity(&minion_emb, &eval)),
            ),
            Err(err) => {
                return FixtureRegressResult {
                    fixture: fixture_name,
                    input_format: Some(resolved.format),
                    ok: false,
                    baseline_path: baseline_path_str,
                    baseline_status: BaselineStatus::Error,
                    baseline_pob2_rev: None,
                    load_ms,
                    eval_ms,
                    output_key_count,
                    diffs: Vec::new(),
                    player_stat_parity: None,
                    minion_stat_parity: None,
                    error: Some(format!("failed to parse embedded Build stats: {err}")),
                };
            }
        }
    } else {
        (None, None)
    };

    let current_snapshot = FixtureSnapshot {
        fixture: fixture_name.clone(),
        input_format: resolved.format,
        milestone: resolved.milestone,
        upstream: upstream.clone(),
        pob2_version: worker.pob2_version.clone(),
        tree_version: worker.tree_version.clone(),
        weapon_set: eval.weapon_set,
        main_socket_group: eval.main_socket_group,
        outputs: eval.outputs,
        non_finite_outputs: eval.non_finite_outputs,
        skill_dps: Some(eval.skill_dps),
        minion_outputs: eval.minion_outputs,
        coverage_summary: CoverageSummary {
            total_passives: eval.coverage.total_passives,
            passive_issues: eval.coverage.passives.len(),
            total_items: eval.coverage.total_items,
            item_issues: eval.coverage.items.len(),
            total_gems: eval.coverage.total_gems,
            gem_issues: eval.coverage.gems.len(),
        },
        warnings: eval.warnings,
    };

    let player_parity_ok = player_stat_parity.as_ref().is_none_or(|p| p.ok);
    let minion_parity_ok = minion_stat_parity.as_ref().is_none_or(|p| p.ok);
    let parity_ok = player_parity_ok && minion_parity_ok;

    if update_baseline {
        if let Err(err) = write_snapshot(&baseline_path, &current_snapshot) {
            return FixtureRegressResult {
                fixture: fixture_name,
                input_format: Some(resolved.format),
                ok: false,
                baseline_path: baseline_path_str,
                baseline_status: BaselineStatus::Error,
                baseline_pob2_rev: None,
                load_ms,
                eval_ms,
                output_key_count,
                diffs: Vec::new(),
                player_stat_parity,
                minion_stat_parity,
                error: Some(format!("failed to write baseline snapshot: {err}")),
            };
        }
        return FixtureRegressResult {
            fixture: fixture_name,
            input_format: Some(resolved.format),
            ok: parity_ok,
            baseline_path: baseline_path_str,
            baseline_status: BaselineStatus::Updated,
            baseline_pob2_rev: Some(upstream.pob2_rev.clone()),
            load_ms,
            eval_ms,
            output_key_count,
            diffs: Vec::new(),
            player_stat_parity,
            minion_stat_parity,
            error: if parity_ok {
                None
            } else if !player_parity_ok {
                Some("embedded PlayerStat parity failed".to_string())
            } else {
                Some("embedded MinionStat parity failed".to_string())
            },
        };
    }

    if !baseline_path.is_file() {
        return FixtureRegressResult {
            fixture: fixture_name,
            input_format: Some(resolved.format),
            ok: false,
            baseline_path: baseline_path_str,
            baseline_status: BaselineStatus::Missing,
            baseline_pob2_rev: None,
            load_ms,
            eval_ms,
            output_key_count,
            diffs: Vec::new(),
            player_stat_parity,
            minion_stat_parity,
            error: Some(
                "missing baseline snapshot; run `poe2lab regress --update-baseline` to record it"
                    .to_string(),
            ),
        };
    }

    let expected_snapshot = match read_snapshot(&baseline_path) {
        Ok(s) => s,
        Err(err) => {
            return FixtureRegressResult {
                fixture: fixture_name,
                input_format: Some(resolved.format),
                ok: false,
                baseline_path: baseline_path_str,
                baseline_status: BaselineStatus::Error,
                baseline_pob2_rev: None,
                load_ms,
                eval_ms,
                output_key_count,
                diffs: Vec::new(),
                player_stat_parity,
                minion_stat_parity,
                error: Some(format!("failed to read baseline snapshot: {err}")),
            };
        }
    };

    let diffs = diff_snapshots(&expected_snapshot, &current_snapshot);
    let baseline_status = if diffs.is_empty() {
        BaselineStatus::Matched
    } else {
        BaselineStatus::Drifted
    };
    let ok = diffs.is_empty() && parity_ok;
    let error = if ok {
        None
    } else if !player_parity_ok {
        Some("embedded PlayerStat parity mismatch".to_string())
    } else if !minion_parity_ok {
        Some("embedded MinionStat parity mismatch".to_string())
    } else {
        Some("outputs drifted from recorded baseline snapshot".to_string())
    };
    FixtureRegressResult {
        fixture: fixture_name,
        input_format: Some(resolved.format),
        ok,
        baseline_path: baseline_path_str,
        baseline_status,
        baseline_pob2_rev: Some(expected_snapshot.upstream.pob2_rev),
        load_ms,
        eval_ms,
        output_key_count,
        diffs,
        player_stat_parity,
        minion_stat_parity,
        error,
    }
}

fn write_snapshot(path: &Path, snapshot: &FixtureSnapshot) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create snapshot dir {}", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(snapshot)?;
    fs::write(path, format!("{json}\n"))
        .with_context(|| format!("failed to write snapshot {}", path.display()))
}

fn read_snapshot(path: &Path) -> Result<FixtureSnapshot> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("failed to read snapshot {}", path.display()))?;
    serde_json::from_str(&text)
        .with_context(|| format!("failed to parse snapshot {}", path.display()))
}
