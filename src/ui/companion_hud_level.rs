use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use crate::buildspec::{BuildSpec, milestone_display_label};
use crate::character::{CharacterProfile, character_dir, load_character};
use crate::copilot::{DEFAULT_HUD_DURATION_MS, HudChime, HudToastKind, HudToastMessage, HudTone};
use crate::db::IndexDb;

use super::api::api_milestone::build_staged_milestones_sync;
use super::api::{AppState, LoadedGameResources, lock_ready_supervisor};
use super::skill_roadmap::build_skill_roadmap_sync;
use super::tree_progression::{build_tree_progression_sync, resolve_set0_leveling_order};

/// Format a level-up HUD card with next 1–2 planned passive nodes and newly unlocked skill/support gems.
pub fn build_level_up_hud_toast(
    state: &AppState,
    slug: &str,
    character_name: &str,
    previous_level: u8,
    new_level: u8,
    current_milestone: &str,
    milestone_updated: bool,
) -> HudToastMessage {
    let ms_label = milestone_display_label(current_milestone);
    let mut metrics = Vec::new();

    if let (Ok(profile), Ok(char_dir)) = (
        load_character(&state.paths, slug),
        character_dir(&state.paths, slug),
    ) {
        let planned_path = char_dir.join("spec.toml");
        let spec_path = if planned_path.is_file() {
            planned_path
        } else {
            char_dir.join("live.toml")
        };
        if let Ok(base_spec) = BuildSpec::from_file(&spec_path) {
            let res = state.resources();
            let next_passives = resolve_next_passive_names(
                &char_dir,
                &spec_path,
                &base_spec,
                &profile,
                current_milestone,
                new_level,
                &res,
            );
            if !next_passives.is_empty() {
                metrics.push(format!("Next Passives: {}", next_passives.join(", ")));
            }
            let unlocked_gems = resolve_unlocked_gems(
                &char_dir,
                &base_spec,
                current_milestone,
                previous_level,
                new_level,
                milestone_updated,
                state,
            );
            if !unlocked_gems.is_empty() {
                metrics.push(format!("Unlocked Gems: {}", unlocked_gems.join(", ")));
            }
        }
    }

    let subtitle = if milestone_updated {
        format!("Milestone advanced → {ms_label}")
    } else {
        format!("{slug} · {ms_label}")
    };

    HudToastMessage {
        kind: HudToastKind::LevelUp,
        tone: HudTone::Good,
        title: format!("Level {new_level} — {character_name}"),
        subtitle: Some(subtitle),
        metrics,
        warnings: Vec::new(),
        duration_ms: DEFAULT_HUD_DURATION_MS,
        chime: Some(HudChime::LevelUp),
    }
}

fn resolve_next_passive_names(
    char_dir: &Path,
    spec_path: &Path,
    base_spec: &BuildSpec,
    profile: &CharacterProfile,
    current_milestone: &str,
    new_level: u8,
    res: &LoadedGameResources,
) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(staged) = build_staged_milestones_sync(res, base_spec, spec_path, profile)
        && let Ok(prog) = build_tree_progression_sync(
            char_dir,
            base_spec,
            &staged,
            current_milestone,
            new_level,
            res,
        )
    {
        let iter = prog.steps.iter().filter(|s| s.action == "allocate");
        let picked: Vec<_> = if prog.has_live_spec {
            iter.filter(|s| !s.live_done).take(2).collect()
        } else {
            let at_or_after: Vec<_> = iter
                .clone()
                .filter(|s| s.estimated_level >= new_level)
                .take(2)
                .collect();
            if !at_or_after.is_empty() {
                at_or_after
            } else {
                iter.take(2).collect()
            }
        };
        for step in picked {
            let label = match step.attribute_choice.as_deref() {
                Some(attr) => format!("{} (+{attr})", step.name),
                None => step.name.clone(),
            };
            if !names.contains(&label) {
                names.push(label);
            }
        }
    }
    if names.is_empty() {
        let cls = (!base_spec.character.class.trim().is_empty())
            .then_some(base_spec.character.class.as_str());
        let asc = (!base_spec.character.ascendancy.trim().is_empty())
            .then_some(base_spec.character.ascendancy.as_str());
        let order = resolve_set0_leveling_order(&res.graph, base_spec);
        let skip = usize::from(new_level.saturating_sub(2)).min(order.len());
        for nid in order.into_iter().skip(skip).take(2) {
            if let Some(node) = res.graph.resolve_node_ref(nid, cls, asc)
                && !node.name.trim().is_empty()
            {
                names.push(node.name.clone());
            }
        }
    }
    names
}

fn lookup_gem_level_requirement(db: &IndexDb, gem_id_or_name: &str) -> Option<u8> {
    let mut stmt = db
        .connection()
        .prepare_cached(
            "SELECT json FROM entities \
             WHERE kind IN ('gem', 'support', 'skill') AND scope = '' \
             AND (id = ?1 OR pob_id = ?1 OR lower(name) = lower(?1)) LIMIT 1",
        )
        .ok()?;
    let raw: String = stmt.query_row([gem_id_or_name], |r| r.get(0)).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    val.get("level_1")
        .and_then(|l| l.get("levelRequirement"))
        .and_then(Value::as_u64)
        .and_then(|n| u8::try_from(n).ok())
}

fn resolve_unlocked_gems(
    char_dir: &Path,
    base_spec: &BuildSpec,
    current_milestone: &str,
    previous_level: u8,
    new_level: u8,
    milestone_updated: bool,
    state: &AppState,
) -> Vec<String> {
    let res = state.resources();
    let Ok(roadmap) = build_skill_roadmap_sync(
        char_dir,
        base_spec,
        current_milestone,
        new_level,
        &res,
        None,
        lock_ready_supervisor(state).ok().as_deref_mut(),
    ) else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut unlocked = Vec::new();
    let mut push_gem = |label: String| {
        if unlocked.len() < 3 && seen.insert(label.to_ascii_lowercase()) {
            unlocked.push(label);
        }
    };

    if let Ok(db) = res.db_pool.checkout() {
        for act in &roadmap.acts {
            for step in &act.steps {
                if step.live_done || step.kind == "Rank" {
                    continue;
                }
                if let Some(gid) = step.gem_id.as_deref()
                    && let Some(req) = lookup_gem_level_requirement(&db, gid)
                    && req > previous_level
                    && req <= new_level
                {
                    push_gem(step.main.clone());
                }
                for sup_name in &step.supports {
                    if let Some(req) = lookup_gem_level_requirement(&db, sup_name)
                        && req > previous_level
                        && req <= new_level
                    {
                        push_gem(sup_name.clone());
                    }
                }
            }
        }
    }

    if milestone_updated
        && let Some(act) = roadmap
            .acts
            .iter()
            .find(|a| a.milestone.eq_ignore_ascii_case(current_milestone))
    {
        for step in &act.steps {
            if !step.live_done && step.kind != "Rank" {
                push_gem(step.main.clone());
            }
        }
    }
    unlocked
}

#[cfg(test)]
mod tests {
    use super::super::companion_hud::build_loot_eval_hud_toast;
    use crate::buildspec::InputFormat;
    use crate::copilot::{
        AttributeDeltas, DpsDeltas, HudChime, HudToastKind, HudTone, ItemEvalReport,
        ItemInputSource, LootEvalRecord, LootEvalVerdict, MaxHitDeltas, MetricDelta, ResistDeltas,
        SlotResolutionKind, SpiritDeltas, WeaponSetItemDelta,
    };
    use crate::eval::UpstreamPins;
    use crate::pob::HelloFrame;

    fn sample_metric(base: f64, cand: f64) -> MetricDelta {
        MetricDelta::compute(base, cand)
    }

    fn sample_loot_report(
        build_input: &str,
        verdict: LootEvalVerdict,
    ) -> (LootEvalRecord, ItemEvalReport) {
        let zero = sample_metric(100.0, 100.0);
        let is_warn = verdict == LootEvalVerdict::Warning;
        let warn_vec = |msg: &str| {
            if is_warn {
                vec![msg.to_string()]
            } else {
                Vec::new()
            }
        };
        let ws = WeaponSetItemDelta {
            weapon_set: 1,
            main_socket_group: 1,
            slot: "Helmet".to_string(),
            replaced_item: Some("Iron Circlet".to_string()),
            evaluated_active: false,
            beyond_belt: false,
            warnings: Vec::new(),
            dps: DpsDeltas {
                full_dps: sample_metric(1000.0, 1125.0),
                combined_dps: sample_metric(1000.0, 1125.0),
                total_dps: sample_metric(1000.0, 1125.0),
                total_dot_dps: zero.clone(),
            },
            max_hits: MaxHitDeltas {
                total_ehp: sample_metric(5000.0, 5400.0),
                life: zero.clone(),
                energy_shield: zero.clone(),
                armour: zero.clone(),
                evasion: zero.clone(),
                physical: sample_metric(4000.0, 4200.0),
                fire: zero.clone(),
                cold: zero.clone(),
                lightning: zero.clone(),
                chaos: zero.clone(),
            },
            resists: ResistDeltas {
                fire: sample_metric(75.0, 90.0),
                cold: sample_metric(75.0, 60.0),
                lightning: zero.clone(),
                chaos: zero.clone(),
                fire_overcap: sample_metric(5.0, 20.0),
                cold_overcap: sample_metric(5.0, -10.0),
                lightning_overcap: zero.clone(),
                chaos_overcap: zero.clone(),
            },
            attributes: AttributeDeltas {
                str_val: zero.clone(),
                dex_val: zero.clone(),
                int_val: zero.clone(),
                req_str: zero.clone(),
                req_dex: zero.clone(),
                req_int: zero.clone(),
                requirements_met_before: true,
                requirements_met_after: !is_warn,
                deficits_after: warn_vec("INT -12"),
            },
            spirit: SpiritDeltas {
                spirit: zero.clone(),
                spirit_unreserved: zero.clone(),
                mana: zero.clone(),
                mana_unreserved: zero.clone(),
                spirit_deficit_after: false,
            },
            movement_speed: zero,
        };
        let baseline_src = if build_input.ends_with("live.toml") {
            "live"
        } else {
            "planned"
        };
        let s = |v: &str| v.to_string();
        let report = ItemEvalReport {
            build_input: s(build_input),
            build_format: InputFormat::BuildSpecToml,
            milestone: Some(s("act3")),
            baseline_source: Some(s(baseline_src)),
            baseline_level: Some(40),
            upstream: UpstreamPins {
                pob2_rev: s("a"),
                skilltree_rev: s("b"),
                luajit_rev: s("c"),
                luautf8_rev: s("d"),
            },
            worker: HelloFrame {
                event: s("hello"),
                pob2_version: s("0.1"),
                tree_version: s("0_4"),
                luajit_version: s("2.1"),
            },
            item_source: ItemInputSource::Clipboard,
            item_name: s("Crown of Storms"),
            base_name: Some(s("Twig Circlet")),
            level_requirement: 42,
            resolved_slot: s("Helmet"),
            slot_resolution: SlotResolutionKind::ItemClassHeader,
            replaced_item: Some(s("Iron Circlet")),
            active_weapon_sets: vec![1],
            weapon_sets: vec![ws],
            alternate_slot_comparisons: Vec::new(),
            warnings: warn_vec("Requires Level 42; character is level 30"),
            has_unparsed_lines: is_warn,
            unparsed_lines: warn_vec("Unparsed custom line"),
            partial_lines: Vec::new(),
            rep_item_coverage: None,
        };
        let record = LootEvalRecord {
            id: "loot-0001".to_string(),
            timestamp: "2026-12-19T16:00:00Z".to_string(),
            item_name: "Crown of Storms".to_string(),
            base_type: "Twig Circlet".to_string(),
            slot: "Helmet".to_string(),
            verdict,
            baseline_source: Some(baseline_src.to_string()),
            baseline_level: Some(40),
            dps_delta_pct: 12.5,
            phys_max_hit_delta_pct: 5.0,
            ehp_delta_pct: 8.0,
            speed_delta_pct: 0.0,
            unparsed_lines: report.unparsed_lines.clone(),
            raw_text: String::new(),
            report: report.clone(),
        };
        (record, report)
    }

    #[test]
    fn hud_manager_and_loot_eval_toast_format_verdicts_and_deduplicate_zone_refresh() {
        let (rec_up, rep_up) =
            sample_loot_report("builds/sorc/live.toml", LootEvalVerdict::Upgrade);
        let up_toast = build_loot_eval_hud_toast(&rec_up, &rep_up);
        assert_eq!(up_toast.kind, HudToastKind::LootEval);
        assert_eq!(up_toast.tone, HudTone::Good);
        assert_eq!(up_toast.chime, Some(HudChime::Upgrade));
        assert_eq!(up_toast.title, "BETTER: Crown of Storms");
        assert_eq!(
            up_toast.subtitle.as_deref(),
            Some("Wear it in Helmet instead of Iron Circlet")
        );
        assert_eq!(
            up_toast.metrics[..4],
            [
                "Damage +12.5%",
                "Survival (EHP) +8.0%",
                "Phys Max Hit +5.0%",
                "Res: Fire +15% · Cold -15%",
            ]
        );

        let (rec_warn, rep_warn) =
            sample_loot_report("builds/sorc/spec.toml", LootEvalVerdict::Warning);
        let warn_toast = build_loot_eval_hud_toast(&rec_warn, &rep_warn);
        assert_eq!(warn_toast.tone, HudTone::Warn);
        assert_eq!(warn_toast.chime, Some(HudChime::Warning));
        assert_eq!(warn_toast.title, "CHECK FIRST: Crown of Storms");
        assert!(
            warn_toast
                .warnings
                .iter()
                .any(|w| w.contains("Requires Level 42"))
        );
        assert!(
            warn_toast
                .warnings
                .iter()
                .any(|w| w == "Not counted: Unparsed custom line")
        );
        assert!(warn_toast.warnings.iter().any(|w| w.contains("INT -12")));
        assert!(
            warn_toast
                .warnings
                .iter()
                .any(|w| w.contains("Cold Res drops below cap"))
        );
    }
}
