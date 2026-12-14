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

impl OutputDiff {
    fn added(key: impl Into<String>, actual: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            kind: DiffKind::Added,
            expected: None,
            actual: Some(actual.into()),
            rel_delta: None,
        }
    }

    fn removed(key: impl Into<String>, expected: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            kind: DiffKind::Removed,
            expected: Some(expected.into()),
            actual: None,
            rel_delta: None,
        }
    }

    fn changed(
        key: impl Into<String>,
        expected: Option<String>,
        actual: Option<String>,
        rel_delta: Option<f64>,
    ) -> Self {
        Self {
            key: key.into(),
            kind: DiffKind::Changed,
            expected,
            actual,
            rel_delta,
        }
    }

    fn changed_values(
        key: impl Into<String>,
        expected: impl Into<String>,
        actual: impl Into<String>,
        rel_delta: Option<f64>,
    ) -> Self {
        Self::changed(key, Some(expected.into()), Some(actual.into()), rel_delta)
    }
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

impl FixtureRegressResult {
    fn new(fixture: String, baseline_path: String) -> Self {
        Self {
            fixture,
            input_format: None,
            ok: false,
            baseline_path,
            baseline_status: BaselineStatus::Error,
            baseline_pob2_rev: None,
            load_ms: 0,
            eval_ms: 0,
            output_key_count: 0,
            diffs: Vec::new(),
            player_stat_parity: None,
            minion_stat_parity: None,
            error: None,
        }
    }

    fn fail(mut self, status: BaselineStatus, error: impl Into<String>) -> Self {
        self.ok = false;
        self.baseline_status = status;
        self.error = Some(error.into());
        self
    }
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

fn rel_delta(actual: f64, expected: f64) -> f64 {
    let scale = actual.abs().max(expected.abs());
    if scale > 0.0 {
        (actual - expected).abs() / scale
    } else {
        0.0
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
                    record_embedded_stat_tag(
                        tag,
                        e,
                        &reader,
                        want_player,
                        want_minion,
                        &mut player_stats,
                        &mut minion_stats,
                    )?;
                }
            }
            Ok(Event::Empty(ref e)) if in_build => {
                let name = e.name();
                let tag = std::str::from_utf8(name.as_ref())
                    .context("invalid UTF-8 XML tag while reading embedded Build stats")?;
                record_embedded_stat_tag(
                    tag,
                    e,
                    &reader,
                    want_player,
                    want_minion,
                    &mut player_stats,
                    &mut minion_stats,
                )?;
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

fn record_embedded_stat_tag(
    tag: &str,
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    want_player: bool,
    want_minion: bool,
    player_stats: &mut BTreeMap<String, String>,
    minion_stats: &mut BTreeMap<String, String>,
) -> Result<()> {
    if want_player && tag == "PlayerStat" {
        extract_player_stat_attrs(e, reader, player_stats)?;
    } else if want_minion && tag == "MinionStat" {
        extract_player_stat_attrs(e, reader, minion_stats)?;
    }
    Ok(())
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
        eval.minion_non_finite_outputs.as_ref(),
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
    let mut push_mismatch = |stat: &str,
                             expected: &str,
                             worker_value: Option<String>,
                             rel: Option<f64>,
                             reason: &str| {
        mismatches.push(PlayerStatMismatch {
            stat: stat.to_string(),
            embedded_value: expected.to_string(),
            worker_value,
            rel_delta: rel,
            reason: reason.to_string(),
        });
    };

    for (stat, raw_expected) in embedded {
        if let Some(actual_scalar) = outputs.and_then(|m| m.get(stat)) {
            checked += 1;
            match actual_scalar {
                OutputScalar::Number(actual_num) => match parse_lua_number(raw_expected) {
                    Some(expected_num) => {
                        if !values_match_6_sig_figs(*actual_num, expected_num) {
                            push_mismatch(
                                stat,
                                raw_expected,
                                Some(actual_num.to_string()),
                                Some(rel_delta(*actual_num, expected_num)),
                                "numeric value differs beyond 6 significant figures",
                            );
                        }
                    }
                    None => push_mismatch(
                        stat,
                        raw_expected,
                        Some(actual_num.to_string()),
                        None,
                        "embedded stat value is not numeric while worker output is numeric",
                    ),
                },
                OutputScalar::Bool(actual_bool) => {
                    let expected_bool = raw_expected.eq_ignore_ascii_case("true");
                    if !expected_bool && !raw_expected.eq_ignore_ascii_case("false") {
                        push_mismatch(
                            stat,
                            raw_expected,
                            Some(actual_bool.to_string()),
                            None,
                            "type mismatch (expected bool)",
                        );
                    } else if *actual_bool != expected_bool {
                        push_mismatch(
                            stat,
                            raw_expected,
                            Some(actual_bool.to_string()),
                            None,
                            "boolean value mismatch",
                        );
                    }
                }
                OutputScalar::String(actual_str) => {
                    if actual_str != raw_expected {
                        push_mismatch(
                            stat,
                            raw_expected,
                            Some(actual_str.clone()),
                            None,
                            "string value mismatch",
                        );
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
                push_mismatch(
                    stat,
                    raw_expected,
                    Some(actual_nf.clone()),
                    None,
                    "non-finite value mismatch",
                );
            }
        } else if skipped_keys.contains(&stat.as_str()) {
            skipped_nested.push(stat.clone());
        } else {
            push_mismatch(stat, raw_expected, None, None, missing_reason);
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
        diffs.push(OutputDiff::changed_values(
            "$weapon_set",
            expected.weapon_set.to_string(),
            actual.weapon_set.to_string(),
            None,
        ));
    }
    if expected.main_socket_group != actual.main_socket_group {
        diffs.push(OutputDiff::changed_values(
            "$main_socket_group",
            expected.main_socket_group.to_string(),
            actual.main_socket_group.to_string(),
            None,
        ));
    }

    diff_scalar_maps(
        "",
        &expected.outputs,
        &actual.outputs,
        Some(&expected.non_finite_outputs),
        Some(&actual.non_finite_outputs),
        &mut diffs,
    );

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

fn diff_scalar_maps(
    prefix: &str,
    expected: &BTreeMap<String, OutputScalar>,
    actual: &BTreeMap<String, OutputScalar>,
    expected_nf: Option<&BTreeMap<String, String>>,
    actual_nf: Option<&BTreeMap<String, String>>,
    diffs: &mut Vec<OutputDiff>,
) {
    let fmt_key = |k: &str| {
        if prefix.is_empty() {
            k.to_string()
        } else {
            format!("{prefix}{k}")
        }
    };

    for (key, exp_val) in expected {
        let full_key = fmt_key(key);
        match actual.get(key) {
            None => {
                if let Some(act_nf) = actual_nf.and_then(|m| m.get(key)) {
                    diffs.push(OutputDiff::changed_values(
                        full_key,
                        format_scalar(exp_val),
                        act_nf.clone(),
                        None,
                    ));
                } else {
                    diffs.push(OutputDiff::removed(full_key, format_scalar(exp_val)));
                }
            }
            Some(act_val) => {
                if let Some(diff) = compare_scalars(&full_key, exp_val, act_val) {
                    diffs.push(diff);
                }
            }
        }
    }

    for (key, act_val) in actual {
        if !expected.contains_key(key) && !expected_nf.is_some_and(|m| m.contains_key(key)) {
            diffs.push(OutputDiff::added(fmt_key(key), format_scalar(act_val)));
        }
    }

    if let (Some(exp_nf_map), Some(act_nf_map)) = (expected_nf, actual_nf) {
        for (key, exp_nf) in exp_nf_map {
            let full_key = fmt_key(key);
            match act_nf_map.get(key) {
                Some(act_nf) if act_nf == exp_nf => {}
                Some(act_nf) => diffs.push(OutputDiff::changed_values(
                    full_key,
                    exp_nf.clone(),
                    act_nf.clone(),
                    None,
                )),
                None => {
                    if let Some(act_val) = actual.get(key) {
                        diffs.push(OutputDiff::changed_values(
                            full_key,
                            exp_nf.clone(),
                            format_scalar(act_val),
                            None,
                        ));
                    } else {
                        diffs.push(OutputDiff::removed(full_key, exp_nf.clone()));
                    }
                }
            }
        }

        for (key, act_nf) in act_nf_map {
            if !exp_nf_map.contains_key(key) && !expected.contains_key(key) {
                diffs.push(OutputDiff::added(fmt_key(key), act_nf.clone()));
            }
        }
    }
}

fn diff_skill_dps(
    expected: &[SkillDpsEntry],
    actual: &[SkillDpsEntry],
    diffs: &mut Vec<OutputDiff>,
) {
    let max_len = expected.len().max(actual.len());
    for idx in 0..max_len {
        match (expected.get(idx), actual.get(idx)) {
            (Some(e), None) => diffs.push(OutputDiff::removed(
                format!("skill_dps[{idx}]"),
                format_skill_dps_entry(e),
            )),
            (None, Some(a)) => diffs.push(OutputDiff::added(
                format!("skill_dps[{idx}]"),
                format_skill_dps_entry(a),
            )),
            (Some(e), Some(a)) => {
                if e.name != a.name {
                    diffs.push(OutputDiff::changed_values(
                        format!("skill_dps[{idx}].name"),
                        e.name.clone(),
                        a.name.clone(),
                        None,
                    ));
                }
                for (field, exp_v, act_v) in [("dps", e.dps, a.dps), ("count", e.count, a.count)] {
                    if !values_match_6_sig_figs(act_v, exp_v) {
                        diffs.push(OutputDiff::changed_values(
                            format!("skill_dps[{idx}].{field}"),
                            exp_v.to_string(),
                            act_v.to_string(),
                            Some(rel_delta(act_v, exp_v)),
                        ));
                    }
                }
                for (field, exp_opt, act_opt) in [
                    ("trigger", &e.trigger, &a.trigger),
                    ("skill_part", &e.skill_part, &a.skill_part),
                    ("source", &e.source, &a.source),
                ] {
                    if exp_opt != act_opt {
                        diffs.push(OutputDiff::changed(
                            format!("skill_dps[{idx}].{field}"),
                            exp_opt.clone(),
                            act_opt.clone(),
                            None,
                        ));
                    }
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
                diffs.push(OutputDiff::removed("minion", "{}"));
            } else {
                for (k, v) in exp_m {
                    diffs.push(OutputDiff::removed(format!("minion.{k}"), format_scalar(v)));
                }
            }
        }
        (None, Some(act_m)) => {
            if act_m.is_empty() {
                diffs.push(OutputDiff::added("minion", "{}"));
            } else {
                for (k, v) in act_m {
                    diffs.push(OutputDiff::added(format!("minion.{k}"), format_scalar(v)));
                }
            }
        }
        (Some(exp_m), Some(act_m)) => {
            diff_scalar_maps("minion.", exp_m, act_m, None, None, diffs);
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
                Some(OutputDiff::changed_values(
                    key,
                    e.to_string(),
                    a.to_string(),
                    Some(rel_delta(*a, *e)),
                ))
            }
        }
        (OutputScalar::Bool(e), OutputScalar::Bool(a)) if e == a => None,
        (OutputScalar::String(e), OutputScalar::String(a)) if e == a => None,
        _ => Some(OutputDiff::changed_values(
            key,
            format_scalar(expected),
            format_scalar(actual),
            None,
        )),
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

fn prepare_regress_inputs(
    paths: &WorkspacePaths,
    opts: &RegressOptions,
) -> Result<(UpstreamPins, PathBuf, PathBuf, Vec<PathBuf>)> {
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

    Ok((upstream, fixtures_dir, snapshots_dir, fixture_paths))
}

fn run_regress_prepared(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    opts: &RegressOptions,
    upstream: UpstreamPins,
    fixtures_dir: PathBuf,
    snapshots_dir: PathBuf,
    fixture_paths: Vec<PathBuf>,
) -> RegressReport {
    let worker = sup
        .boot_info()
        .map(|b| b.hello.clone())
        .unwrap_or(HelloFrame {
            event: "hello".to_string(),
            tree_version: String::new(),
            luajit_version: String::new(),
            pob2_version: String::new(),
        });

    let results: Vec<FixtureRegressResult> = fixture_paths
        .iter()
        .map(|path| {
            evaluate_regression_fixture(
                paths,
                sup,
                path,
                &snapshots_dir,
                &upstream,
                &worker,
                opts.update_baseline,
            )
        })
        .collect();

    let total_fixtures = results.len();
    let passed_fixtures = results.iter().filter(|r| r.ok).count();
    let failed_fixtures = total_fixtures - passed_fixtures;

    RegressReport {
        ok: failed_fixtures == 0,
        updated_baselines: opts.update_baseline,
        fixtures_dir: fixtures_dir.display().to_string(),
        upstream,
        worker,
        total_fixtures,
        passed_fixtures,
        failed_fixtures,
        fixtures: results,
    }
}

/// Run the regression suite across every fixture in `tests/fixtures/regress/` (or a custom directory)
/// using an already-running [`PobSupervisor`].
pub fn run_regress_with_supervisor(
    paths: &WorkspacePaths,
    sup: &mut PobSupervisor,
    opts: &RegressOptions,
) -> Result<RegressReport> {
    let (upstream, fixtures_dir, snapshots_dir, fixture_paths) =
        prepare_regress_inputs(paths, opts)?;
    Ok(run_regress_prepared(
        paths,
        sup,
        opts,
        upstream,
        fixtures_dir,
        snapshots_dir,
        fixture_paths,
    ))
}

/// Run the regression suite across every fixture in `tests/fixtures/regress/` (or a custom directory)
/// using a single persistent [`PobSupervisor`].
pub fn run_regress(paths: &WorkspacePaths, opts: &RegressOptions) -> Result<RegressReport> {
    let (upstream, fixtures_dir, snapshots_dir, fixture_paths) =
        prepare_regress_inputs(paths, opts)?;
    let mut sup = PobSupervisor::new(paths.clone(), opts.boot_timeout, opts.request_timeout)?;
    let report = run_regress_prepared(
        paths,
        &mut sup,
        opts,
        upstream,
        fixtures_dir,
        snapshots_dir,
        fixture_paths,
    );
    let _ = sup.shutdown();
    Ok(report)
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
    let mut res =
        FixtureRegressResult::new(fixture_name.clone(), baseline_path.display().to_string());

    let fixture_str = fixture_path.display().to_string();
    let resolved = match try_resolve_raw_xml_fast(&fixture_str).and_then(|opt| match opt {
        Some(r) => Ok(r),
        None => resolve_build_input_in_workspace(&fixture_str, None, Some(paths)),
    }) {
        Ok(r) => r,
        Err(err) => return res.fail(BaselineStatus::Error, format!("{err:#}")),
    };
    res.input_format = Some(resolved.format);

    let load_start = Instant::now();
    if let Err(err) = sup.load_xml(&resolved.xml) {
        res.load_ms = load_start.elapsed().as_millis() as u64;
        return res.fail(BaselineStatus::Error, err.to_string());
    }
    res.load_ms = load_start.elapsed().as_millis() as u64;

    let eval_start = Instant::now();
    let eval = match sup.eval(None, None) {
        Ok(e) => e,
        Err(err) => {
            res.eval_ms = eval_start.elapsed().as_millis() as u64;
            return res.fail(BaselineStatus::Error, err.to_string());
        }
    };
    res.eval_ms = eval_start.elapsed().as_millis() as u64;
    res.output_key_count = eval.outputs.len();

    if resolved.format == InputFormat::Pob2Xml {
        match parse_embedded_build_stats_both(&resolved.xml) {
            Ok((player_emb, minion_emb)) => {
                res.player_stat_parity =
                    (!player_emb.is_empty()).then(|| verify_player_stat_parity(&player_emb, &eval));
                res.minion_stat_parity =
                    (!minion_emb.is_empty()).then(|| verify_minion_stat_parity(&minion_emb, &eval));
            }
            Err(err) => {
                return res.fail(
                    BaselineStatus::Error,
                    format!("failed to parse embedded Build stats: {err}"),
                );
            }
        }
    }

    let current_snapshot = FixtureSnapshot {
        fixture: fixture_name,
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

    let player_parity_ok = res.player_stat_parity.as_ref().is_none_or(|p| p.ok);
    let minion_parity_ok = res.minion_stat_parity.as_ref().is_none_or(|p| p.ok);
    let parity_ok = player_parity_ok && minion_parity_ok;

    if update_baseline {
        if let Err(err) = write_snapshot(&baseline_path, &current_snapshot) {
            return res.fail(
                BaselineStatus::Error,
                format!("failed to write baseline snapshot: {err}"),
            );
        }
        res.ok = parity_ok;
        res.baseline_status = BaselineStatus::Updated;
        res.baseline_pob2_rev = Some(upstream.pob2_rev.clone());
        res.error = if parity_ok {
            None
        } else if !player_parity_ok {
            Some("embedded PlayerStat parity failed".to_string())
        } else {
            Some("embedded MinionStat parity failed".to_string())
        };
        return res;
    }

    if !baseline_path.is_file() {
        return res.fail(
            BaselineStatus::Missing,
            "missing baseline snapshot; run `poe2lab regress --update-baseline` to record it",
        );
    }

    let expected_snapshot = match read_snapshot(&baseline_path) {
        Ok(s) => s,
        Err(err) => {
            return res.fail(
                BaselineStatus::Error,
                format!("failed to read baseline snapshot: {err}"),
            );
        }
    };

    let diffs = diff_snapshots(&expected_snapshot, &current_snapshot);
    res.baseline_status = if diffs.is_empty() {
        BaselineStatus::Matched
    } else {
        BaselineStatus::Drifted
    };
    res.ok = diffs.is_empty() && parity_ok;
    res.baseline_pob2_rev = Some(expected_snapshot.upstream.pob2_rev);
    res.diffs = diffs;
    res.error = if res.ok {
        None
    } else if !player_parity_ok {
        Some("embedded PlayerStat parity mismatch".to_string())
    } else if !minion_parity_ok {
        Some("embedded MinionStat parity mismatch".to_string())
    } else {
        Some("outputs drifted from recorded baseline snapshot".to_string())
    };
    res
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
