use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::guardrails::{MilestonesFile, canonical_milestone_rank};
use crate::tree::{PassiveGraph, TreeValidationReport};

pub use crate::guardrails::{
    CANONICAL_MILESTONES, MilestoneVariantSource, StagedMilestoneSpec, derive_milestone_variant,
};

use super::ggg_build::{
    Build, BuildInventorySlot, BuildPassive, BuildPassiveEntry, BuildSkill, BuildSkillEntry,
    BuildSupport, BuildSupportEntry, ExportIndex, ExportWarning, SerializeBuildOptions,
    SerializedGggBuild, serialize_ggg_build, validate_ggg_build,
};

/// Controls how staged `.build` files are emitted (§6.7, §8 Q1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StagingMode {
    /// Default until §8 Q1 is confirmed in-game: one `.build` file per milestone, each with
    /// a legal, connected prefix of the final tree.
    #[default]
    PerMilestone,
    /// Opt-in unified `.build` file using `level_interval` spans across milestones.
    UnifiedLevelInterval,
}

/// A serialized `.build` artifact ready to be written to disk.
#[derive(Debug, Clone)]
pub struct StagedBuildArtifact {
    pub filename: String,
    pub milestone: String,
    pub level: u8,
    pub source: MilestoneVariantSource,
    pub tree_validation: TreeValidationReport,
    pub serialized: SerializedGggBuild,
}

/// Resolve the ordered list of milestone names to stage for a build.
///
/// When `explicit` is empty/None, returns all canonical milestones from `act1` up to and
/// including `target_milestone`.
pub fn resolve_milestones_to_stage(
    milestones_file: &MilestonesFile,
    target_milestone: &str,
    explicit: Option<&[String]>,
) -> Result<Vec<String>> {
    if let Some(list) = explicit
        && !list.is_empty()
    {
        let mut out = Vec::with_capacity(list.len());
        for name in list {
            let trimmed = name.trim();
            milestones_file.get(trimmed)?;
            if !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_string());
            }
        }
        // Sort canonically so out-of-order `--milestone` flags never scramble progression or
        // collapse `UnifiedLevelInterval` level spans (`docs/AUDIT.md` M16).
        out.sort_by_key(|m| canonical_milestone_rank(m));
        return Ok(out);
    }

    let target = if target_milestone.trim().is_empty() {
        "endgame"
    } else {
        target_milestone.trim()
    };
    milestones_file.get(target)?;

    if let Some(pos) = CANONICAL_MILESTONES.iter().position(|&m| m == target) {
        let mut out = Vec::with_capacity(pos + 1);
        for &m in &CANONICAL_MILESTONES[..=pos] {
            if milestones_file.milestones.contains_key(m) {
                out.push(m.to_string());
            }
        }
        Ok(out)
    } else {
        Ok(vec![target.to_string()])
    }
}

/// Sanitize a build slug or label into a Windows/NTFS- and POSIX-safe filename stem,
/// matching `BuildExportPoE2.lua:21-25` while preventing `.`/`..` traversal, trailing dots/spaces,
/// and Windows reserved device names (`docs/AUDIT.md` H23).
pub fn sanitize_filename_component(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "unnamed-build".to_string();
    }
    let cleaned: String = trimmed
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                || c.is_control()
                || c.is_whitespace()
            {
                '-'
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.trim_matches(|c: char| c == '-' || c == '.' || c.is_whitespace());
    if collapsed.is_empty() {
        return "unnamed-build".to_string();
    }
    if is_windows_reserved_device_name(collapsed) {
        return format!("build-{collapsed}");
    }
    collapsed.to_string()
}

fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Human-friendly milestone title for `.build` `name` headers.
pub fn milestone_display_label(milestone: &str) -> &str {
    match milestone {
        "act1" => "Act 1",
        "act3" => "Act 3",
        "act6" => "Act 6",
        "early-maps" => "Early Maps",
        "endgame" => "Endgame",
        other => other,
    }
}

/// Stage serialized `.build` artifacts across the requested milestones.
pub fn build_staged_artifacts(
    slug: &str,
    staged_specs: &[StagedMilestoneSpec],
    graph: &PassiveGraph,
    index: &ExportIndex,
    mode: StagingMode,
    link: Option<&str>,
) -> Result<Vec<StagedBuildArtifact>> {
    if staged_specs.is_empty() {
        bail!("no milestones selected for staging");
    }

    let safe_slug = sanitize_filename_component(slug);

    match mode {
        StagingMode::PerMilestone => {
            let mut out = Vec::with_capacity(staged_specs.len());
            for stage in staged_specs {
                let display_ms = milestone_display_label(&stage.milestone);
                let build_name = format!("{slug} - {display_ms} (Lv {})", stage.level);
                let mut opts =
                    SerializeBuildOptions::for_milestone(build_name, Some(stage.milestone.clone()));
                opts.link = link.map(ToOwned::to_owned);

                let serialized = serialize_ggg_build(&stage.spec, graph, index, &opts)?;
                let filename = format!(
                    "{safe_slug}_{:02}_{}.build",
                    stage.index + 1,
                    sanitize_filename_component(&stage.milestone)
                );
                out.push(StagedBuildArtifact {
                    filename,
                    milestone: stage.milestone.clone(),
                    level: stage.level,
                    source: stage.source.clone(),
                    tree_validation: stage.tree_validation.clone(),
                    serialized,
                });
            }
            Ok(out)
        }
        StagingMode::UnifiedLevelInterval => {
            let artifact = build_unified_level_interval_artifact(
                slug,
                &safe_slug,
                staged_specs,
                graph,
                index,
                link,
            )?;
            Ok(vec![artifact])
        }
    }
}

fn build_unified_level_interval_artifact(
    slug: &str,
    safe_slug: &str,
    staged_specs: &[StagedMilestoneSpec],
    graph: &PassiveGraph,
    index: &ExportIndex,
    link: Option<&str>,
) -> Result<StagedBuildArtifact> {
    // M16: Sort stages canonically before computing level intervals or picking the final stage.
    let mut ordered_stages: Vec<&StagedMilestoneSpec> = staged_specs.iter().collect();
    ordered_stages.sort_by_key(|st| (canonical_milestone_rank(&st.milestone), st.level, st.index));

    let mut intervals: Vec<[u8; 2]> = Vec::with_capacity(ordered_stages.len());
    let mut prev_end = 0u8;
    for (i, st) in ordered_stages.iter().enumerate() {
        let start = if i == 0 {
            1
        } else {
            prev_end.saturating_add(1).min(100)
        };
        let end = if i + 1 == ordered_stages.len() {
            100
        } else {
            st.level.max(start).min(100)
        };
        intervals.push([start, end]);
        prev_end = end;
    }

    // Serialize each milestone independently first so we reuse all index/warning/markup logic.
    let mut per_stage: Vec<(usize, SerializedGggBuild)> = Vec::with_capacity(ordered_stages.len());
    for (i, st) in ordered_stages.iter().enumerate() {
        let mut opts =
            SerializeBuildOptions::for_milestone(slug.to_string(), Some(st.milestone.clone()));
        opts.link = link.map(ToOwned::to_owned);
        let ser = serialize_ggg_build(&st.spec, graph, index, &opts)?;
        per_stage.push((i, ser));
    }

    let final_stage = *ordered_stages.last().expect("non-empty ordered_stages");
    let (_, final_ser) = per_stage.last().expect("non-empty per_stage");

    // Union passives across all stages, preserving respecced earlier-only passives with their
    // active contiguous `[start, end]` level intervals.
    let mut passive_timelines: BTreeMap<(String, u8), Vec<StageAppearance>> = BTreeMap::new();
    for (idx, ser) in &per_stage {
        if let Some(passives) = &ser.build.passives {
            for p in passives {
                let entry = passive_timelines
                    .entry((p.id().to_string(), p.weapon_set()))
                    .or_default();
                if entry.last().is_none_or(|(last_idx, _)| *last_idx != *idx) {
                    entry.push((*idx, p.additional_text().map(ToOwned::to_owned)));
                }
            }
        }
    }

    let mut unified_passives: Vec<BuildPassiveEntry> = Vec::new();
    for ((id, ws), appearances) in passive_timelines {
        for (lo, hi, additional_text) in contiguous_stage_runs(&appearances) {
            unified_passives.push(BuildPassiveEntry::Object(BuildPassive {
                id: id.clone(),
                level_interval: Some([intervals[lo][0], intervals[hi][1]]),
                weapon_set: Some(ws),
                additional_text,
            }));
        }
    }

    // Union skills and support gems across all stages, preserving earlier-milestone leveling
    // skills (e.g. `Arc` in `spec.act1.toml`) alongside endgame skills.
    let unified_skills = build_unified_skills(&per_stage, &intervals);

    // Inventory slots carry each milestone's exact `[start, end]` interval.
    let mut unified_slots: Vec<BuildInventorySlot> = Vec::new();
    for (idx, ser) in &per_stage {
        let interval = intervals[*idx];
        if let Some(slots) = &ser.build.inventory_slots {
            for slot in slots {
                let mut cloned = slot.clone();
                cloned.level_interval = Some(interval);
                unified_slots.push(cloned);
            }
        }
    }

    // Collect warnings from the final stage plus any distinct warnings from earlier stages.
    let all_warnings = collect_deduplicated_stage_warnings(&per_stage, final_ser);

    let build = Build {
        name: final_ser.build.name.clone(),
        author: final_ser.build.author.clone(),
        link: final_ser.build.link.clone(),
        description: final_ser.build.description.clone(),
        ascendancy: final_ser.build.ascendancy.clone(),
        passives: Some(unified_passives),
        skills: Some(unified_skills),
        inventory_slots: Some(unified_slots),
    };

    validate_ggg_build(&build)?;
    let json = serde_json::to_string_pretty(&build)
        .context("failed to serialize unified GGG .build JSON")?;

    Ok(StagedBuildArtifact {
        filename: format!("{safe_slug}.build"),
        milestone: final_stage.milestone.clone(),
        level: final_stage.level,
        source: final_stage.source.clone(),
        tree_validation: final_stage.tree_validation.clone(),
        serialized: SerializedGggBuild {
            build,
            json,
            warnings: all_warnings,
        },
    })
}

type StageAppearance = (usize, Option<String>);
type StageRun = (usize, usize, Option<String>);

#[derive(Debug, Default)]
struct UnifiedSupportTimeline {
    first_seen: (usize, usize),
    appearances: Vec<StageAppearance>,
}

#[derive(Debug, Default)]
struct UnifiedSkillTimeline {
    first_seen: (usize, usize),
    appearances: Vec<StageAppearance>,
    supports: BTreeMap<(String, usize), UnifiedSupportTimeline>,
}

fn build_unified_skills(
    per_stage: &[(usize, SerializedGggBuild)],
    intervals: &[[u8; 2]],
) -> Vec<BuildSkillEntry> {
    let mut timelines: BTreeMap<(String, usize), UnifiedSkillTimeline> = BTreeMap::new();

    for (stage_idx, ser) in per_stage {
        let Some(skills) = &ser.build.skills else {
            continue;
        };
        let mut skill_occ: HashMap<String, usize> = HashMap::new();
        for (group_pos, entry) in skills.iter().enumerate() {
            let sid = entry.id().to_string();
            let occ = {
                let count = skill_occ.entry(sid.clone()).or_insert(0);
                let cur = *count;
                *count += 1;
                cur
            };
            let skill_text = entry.as_object().and_then(|s| s.additional_text.clone());

            let tl = timelines
                .entry((sid, occ))
                .or_insert_with(|| UnifiedSkillTimeline {
                    first_seen: (*stage_idx, group_pos),
                    appearances: Vec::new(),
                    supports: BTreeMap::new(),
                });
            if tl.appearances.last().is_none_or(|(s, _)| *s != *stage_idx) {
                tl.appearances.push((*stage_idx, skill_text));
            }

            if let Some(sups) = entry.as_object().and_then(|s| s.support_skills.as_deref()) {
                let mut sup_occ_map: HashMap<String, usize> = HashMap::new();
                for (sup_pos, sup) in sups.iter().enumerate() {
                    let sup_id = sup.id().to_string();
                    let sup_occ = {
                        let count = sup_occ_map.entry(sup_id.clone()).or_insert(0);
                        let cur = *count;
                        *count += 1;
                        cur
                    };
                    let stl = tl.supports.entry((sup_id, sup_occ)).or_insert_with(|| {
                        UnifiedSupportTimeline {
                            first_seen: (*stage_idx, sup_pos),
                            appearances: Vec::new(),
                        }
                    });
                    if stl.appearances.last().is_none_or(|(s, _)| *s != *stage_idx) {
                        stl.appearances
                            .push((*stage_idx, sup.additional_text().map(ToOwned::to_owned)));
                    }
                }
            }
        }
    }

    let mut ordered_skills: Vec<((String, usize), UnifiedSkillTimeline)> =
        timelines.into_iter().collect();
    ordered_skills.sort_by_key(|(_, tl)| tl.first_seen);

    let mut out = Vec::new();
    for ((sid, _), tl) in ordered_skills {
        let mut ordered_sups: Vec<((String, usize), UnifiedSupportTimeline)> =
            tl.supports.into_iter().collect();
        ordered_sups.sort_by_key(|(_, stl)| stl.first_seen);

        for (lo, hi, additional_text) in contiguous_stage_runs(&tl.appearances) {
            let mut support_entries = Vec::new();
            for ((sup_id, _), stl) in &ordered_sups {
                let in_span: Vec<StageAppearance> = stl
                    .appearances
                    .iter()
                    .filter(|(s, _)| *s >= lo && *s <= hi)
                    .cloned()
                    .collect();
                for (slo, shi, sup_text) in contiguous_stage_runs(&in_span) {
                    support_entries.push(BuildSupportEntry::Object(BuildSupport {
                        id: sup_id.clone(),
                        level_interval: Some([intervals[slo][0], intervals[shi][1]]),
                        additional_text: sup_text,
                    }));
                }
            }

            out.push(BuildSkillEntry::Object(BuildSkill {
                id: sid.clone(),
                level_interval: Some([intervals[lo][0], intervals[hi][1]]),
                additional_text,
                support_skills: if support_entries.is_empty() {
                    None
                } else {
                    Some(support_entries)
                },
            }));
        }
    }

    out
}

fn contiguous_stage_runs(appearances: &[StageAppearance]) -> Vec<StageRun> {
    let mut runs: Vec<(usize, usize, Option<String>)> = Vec::new();
    for (stage_idx, text) in appearances {
        if let Some((_lo, hi, cur_text)) = runs.last_mut()
            && *stage_idx == *hi + 1
        {
            *hi = *stage_idx;
            if text.is_some() {
                *cur_text = text.clone();
            }
        } else {
            runs.push((*stage_idx, *stage_idx, text.clone()));
        }
    }
    runs
}

fn collect_deduplicated_stage_warnings(
    per_stage: &[(usize, SerializedGggBuild)],
    final_ser: &SerializedGggBuild,
) -> Vec<ExportWarning> {
    let mut all_warnings: Vec<ExportWarning> = Vec::new();
    let mut seen = BTreeSet::new();

    let mut push_unique = |w: &ExportWarning| {
        let key = (
            w.code,
            w.entity_id.clone(),
            w.entity_name.clone(),
            w.dropped,
            w.message.clone(),
        );
        if seen.insert(key) {
            all_warnings.push(w.clone());
        }
    };

    for w in &final_ser.warnings {
        push_unique(w);
    }
    for (_, ser) in &per_stage[..per_stage.len().saturating_sub(1)] {
        for w in &ser.warnings {
            push_unique(w);
        }
    }

    all_warnings
}
