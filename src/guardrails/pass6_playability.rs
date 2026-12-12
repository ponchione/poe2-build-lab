use std::collections::BTreeMap;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, SkillGroup};
use crate::db::IndexDb;
use crate::pob::EvalOutput;

use super::output_keys::OutputKeyRegistry;
use super::profiles::GuardrailProfile;
use super::types::{AuditFinding, FindingSeverity};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillPlayabilityEntry {
    pub group_index: usize,
    pub label: String,
    pub declared_role: String,
    pub classification: String,
    pub is_persistent_gem: bool,
    pub counts_as_clear: bool,
    pub counts_as_active_combat: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maintenance_loop_secs: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pass6PlayabilityReport {
    pub passed: bool,
    pub clear_buttons: usize,
    pub max_clear_buttons: usize,
    pub active_combat_buttons: usize,
    pub max_active_combat_buttons: usize,
    pub movement_buttons: usize,
    pub persistent_or_passive_groups: usize,
    pub min_maintenance_loop_secs: f64,
    #[serde(default)]
    pub skills: Vec<SkillPlayabilityEntry>,
    #[serde(default)]
    pub findings: Vec<AuditFinding>,
}

/// Pass 6 — Playability & clunk budget (§6.6).
///
/// Counts enabled skill groups by their declared `role` (cross-checking `persistent` gem tags
/// in `data/poe2.db` so persistent Spirit reservations like Ghost Dance / Wind Dancer do not
/// falsely consume active button slots), and enforces `max_clear_buttons`,
/// `max_active_combat_buttons`, and `min_maintenance_loop_secs`.
pub fn run_pass6_playability(
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    keys: &OutputKeyRegistry,
    maintenance_evals: &BTreeMap<usize, EvalOutput>,
    db: &IndexDb,
) -> Result<Pass6PlayabilityReport> {
    let cfg = &profile.playability;
    let mut findings: Vec<AuditFinding> = Vec::new();
    let mut skills_out: Vec<SkillPlayabilityEntry> = Vec::new();

    let mut clear_buttons = 0usize;
    let mut active_combat_buttons = 0usize;
    let mut movement_buttons = 0usize;
    let mut persistent_or_passive_groups = 0usize;

    for (idx, group) in spec.skills.iter().enumerate() {
        if !group.enabled {
            continue;
        }
        let group_idx = idx + 1;
        let label = group
            .label
            .clone()
            .or_else(|| group.gems.first().map(|g| g.id.clone()))
            .unwrap_or_else(|| format!("Group {group_idx}"));

        let caps = inspect_group_db_capabilities(group, db)?;
        let is_persistent = caps.is_persistent;
        let raw_role = group.role.trim();
        let (role_base, explicit_loop_secs) = parse_role_and_loop_secs(raw_role, group);

        let (classification, counts_clear, counts_active, check_maintenance_loop) =
            match role_base.as_str() {
                "clear_primary" | "clear_secondary" | "clear" => {
                    ("clear", true, true, false)
                }
                "boss" | "boss_primary" | "boss_secondary" | "single_target" | "combat"
                | "curse" | "mark" | "debuff" | "warcry" | "burst" | "combo" | "utility"
                | "active_buff" => ("active_combat", false, true, false),
                "maintenance_buff" | "maintenance" | "maintenance_loop" | "buff" => {
                    if is_persistent && explicit_loop_secs.is_none() {
                        ("persistent_buff", false, false, false)
                    } else {
                        ("active_maintenance", false, true, true)
                    }
                }
                "movement" | "travel" => {
                    if !caps.is_movement {
                        findings.push(AuditFinding::error(
                            6,
                            "UNVERIFIED_EXEMPT_SKILL_ROLE",
                            format!(
                                "skill group {group_idx} ('{label}') declares exempt role '{raw_role}', but no enabled gem in the group has movement/travel tags in data/poe2.db"
                            ),
                        ));
                        ("active_combat", false, true, false)
                    } else if group.full_dps {
                        ("movement_combat", false, true, false)
                    } else {
                        ("movement", false, false, false)
                    }
                }
                "aura" | "herald" | "persistent" | "spirit_buff" | "triggered" | "meta"
                | "passive" => {
                    let verified = match role_base.as_str() {
                        "aura" => caps.is_aura || caps.is_persistent,
                        "herald" => caps.is_herald || caps.is_persistent,
                        "persistent" | "spirit_buff" => caps.is_persistent,
                        "triggered" | "meta" => caps.is_triggered_or_meta,
                        "passive" => {
                            caps.is_persistent
                                || caps.is_triggered_or_meta
                                || caps.no_attack_or_cast_time
                        }
                        _ => false,
                    };
                    if verified {
                        ("persistent_or_passive", false, false, false)
                    } else {
                        findings.push(AuditFinding::error(
                            6,
                            "UNVERIFIED_EXEMPT_SKILL_ROLE",
                            format!(
                                "skill group {group_idx} ('{label}') declares exempt role '{raw_role}', which is not backed by active gem tags/skill_types in data/poe2.db"
                            ),
                        ));
                        ("active_combat", false, true, false)
                    }
                }
                "" => {
                    if is_persistent {
                        ("persistent_or_passive", false, false, false)
                    } else {
                        findings.push(AuditFinding::warning(
                            6,
                            "UNDECLARED_SKILL_ROLE",
                            format!(
                                "skill group {group_idx} ('{label}') has no declared `role`; counted conservatively as an active combat button"
                            ),
                        ));
                        ("undeclared_active", false, true, false)
                    }
                }
                other => {
                    if other.starts_with("clear") {
                        ("clear", true, true, false)
                    } else {
                        findings.push(AuditFinding::warning(
                            6,
                            "UNKNOWN_SKILL_ROLE",
                            format!(
                                "skill group {group_idx} ('{label}') declares unrecognized role '{raw_role}'; falling back to DB/active classification"
                            ),
                        ));
                        if is_persistent {
                            ("persistent_or_passive", false, false, false)
                        } else {
                            ("active_combat", false, true, false)
                        }
                    }
                }
            };

        if counts_clear {
            clear_buttons += 1;
        }
        if counts_active {
            active_combat_buttons += 1;
        }
        if classification == "movement" || classification == "movement_combat" {
            movement_buttons += 1;
        }
        if classification == "persistent_buff" || classification == "persistent_or_passive" {
            persistent_or_passive_groups += 1;
        }

        let mut loop_secs = explicit_loop_secs;
        if check_maintenance_loop && loop_secs.is_none()
            && let Some(eval_out) = maintenance_evals.get(&group_idx)
            && keys.is_verified("Duration")
            && let Some(dur) = eval_out.get_f64("Duration")
            && dur > 0.0
        {
            loop_secs = Some(dur);
        }

        if check_maintenance_loop
            && let Some(dur) = loop_secs
            && dur + 1e-6 < cfg.min_maintenance_loop_secs
        {
            findings.push(AuditFinding::error(
                6,
                "SHORT_MAINTENANCE_LOOP",
                format!(
                    "active maintenance skill '{}' (group {group_idx}) has loop duration {dur:.2}s, shorter than profile minimum {:.1}s",
                    label, cfg.min_maintenance_loop_secs
                ),
            ));
        }

        skills_out.push(SkillPlayabilityEntry {
            group_index: group_idx,
            label,
            declared_role: raw_role.to_string(),
            classification: classification.to_string(),
            is_persistent_gem: is_persistent,
            counts_as_clear: counts_clear,
            counts_as_active_combat: counts_active,
            maintenance_loop_secs: loop_secs,
        });
    }

    if clear_buttons > cfg.max_clear_buttons {
        findings.push(AuditFinding::error(
            6,
            "TOO_MANY_CLEAR_BUTTONS",
            format!(
                "build declares {clear_buttons} clear button(s), exceeding profile limit of {}",
                cfg.max_clear_buttons
            ),
        ));
    }

    if active_combat_buttons > cfg.max_active_combat_buttons {
        findings.push(AuditFinding::error(
            6,
            "TOO_MANY_ACTIVE_BUTTONS",
            format!(
                "build declares {active_combat_buttons} active combat button(s), exceeding profile limit of {}",
                cfg.max_active_combat_buttons
            ),
        ));
    }

    let passed = findings
        .iter()
        .all(|f| f.severity != FindingSeverity::Error);

    Ok(Pass6PlayabilityReport {
        passed,
        clear_buttons,
        max_clear_buttons: cfg.max_clear_buttons,
        active_combat_buttons,
        max_active_combat_buttons: cfg.max_active_combat_buttons,
        movement_buttons,
        persistent_or_passive_groups,
        min_maintenance_loop_secs: cfg.min_maintenance_loop_secs,
        skills: skills_out,
        findings,
    })
}

/// Returns 1-based group indices for enabled non-persistent maintenance skill groups that may need
/// a PoB2 `Duration` lookup.
pub fn non_persistent_maintenance_group_indices(
    spec: &BuildSpec,
    db: &IndexDb,
) -> Result<Vec<usize>> {
    let mut out = Vec::new();
    for (idx, group) in spec.skills.iter().enumerate() {
        if !group.enabled {
            continue;
        }
        let (role_base, explicit_secs) = parse_role_and_loop_secs(group.role.trim(), group);
        if matches!(
            role_base.as_str(),
            "maintenance_buff" | "maintenance" | "maintenance_loop" | "buff"
        ) && explicit_secs.is_none()
            && !inspect_group_db_capabilities(group, db)?.is_persistent
        {
            out.push(idx + 1);
        }
    }
    Ok(out)
}

#[derive(Debug, Default, Clone, Copy)]
struct GroupDbCapabilities {
    is_persistent: bool,
    is_aura: bool,
    is_herald: bool,
    is_movement: bool,
    is_triggered_or_meta: bool,
    no_attack_or_cast_time: bool,
}

/// Scans all enabled gems in `group` against `data/poe2.db` (`gem`, `skill`, and `support`),
/// ignoring support gems for persistent/aura/herald/movement flags so supports like
/// `SupportGemClarity` cannot mask active skills, while still recognizing trigger supports and
/// multi-gem meta setups like `[Fireball, Cast on Critical]`.
fn inspect_group_db_capabilities(group: &SkillGroup, db: &IndexDb) -> Result<GroupDbCapabilities> {
    let mut caps = GroupDbCapabilities::default();

    for gem in group.gems.iter().filter(|g| g.enabled) {
        if let Some(row) = db.get_entity("gem", &gem.id, "")? {
            let is_support = row
                .json
                .get("is_support")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            if is_support {
                merge_support_capabilities(&row.json, &mut caps);
            } else {
                merge_active_capabilities(&row.json, &mut caps);
            }
        } else if let Some(support_row) = db.get_entity("support", &gem.id, "")? {
            merge_support_capabilities(&support_row.json, &mut caps);
        }

        let skill_id = gem.skill_id.as_deref().unwrap_or("").trim();
        if !skill_id.is_empty()
            && let Some(skill_row) = db.get_entity("skill", skill_id, "")?
        {
            let is_support = skill_row
                .json
                .get("is_support")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            if is_support {
                merge_support_capabilities(&skill_row.json, &mut caps);
            } else {
                merge_active_capabilities(&skill_row.json, &mut caps);
            }
        }
    }

    Ok(caps)
}

fn json_str_list_contains(val: &serde_json::Value, field: &str, needle: &str) -> bool {
    val.get(field)
        .and_then(serde_json::Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .any(|s| s.eq_ignore_ascii_case(needle))
        })
}

fn merge_support_capabilities(json: &serde_json::Value, caps: &mut GroupDbCapabilities) {
    if json_str_list_contains(json, "add_skill_types", "Triggers") {
        caps.is_triggered_or_meta = true;
    }
}

fn merge_active_capabilities(json: &serde_json::Value, caps: &mut GroupDbCapabilities) {
    let is_warcry = json_str_list_contains(json, "tags", "warcry")
        || json_str_list_contains(json, "skill_types", "Warcry");
    let has_travel = json_str_list_contains(json, "tags", "travel")
        || json_str_list_contains(json, "skill_types", "Travel")
        || json_str_list_contains(json, "skill_types", "Movement");

    if has_travel {
        caps.is_movement = true;
    }

    if json_str_list_contains(json, "tags", "persistent")
        || json_str_list_contains(json, "skill_types", "Persistent")
        || json_str_list_contains(json, "skill_types", "HasReservation")
        || json_str_list_contains(json, "skill_types", "OngoingSkill")
    {
        caps.is_persistent = true;
    }

    if json_str_list_contains(json, "tags", "aura")
        || json_str_list_contains(json, "skill_types", "Aura")
        || json_str_list_contains(json, "skill_types", "IsBlasphemy")
    {
        caps.is_aura = true;
    }

    if json_str_list_contains(json, "tags", "herald")
        || json_str_list_contains(json, "skill_types", "Herald")
    {
        caps.is_herald = true;
    }

    let is_trigger_flag = json
        .get("is_trigger")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let is_meta_or_invocation = json_str_list_contains(json, "tags", "meta")
        || json_str_list_contains(json, "tags", "invocation")
        || json_str_list_contains(json, "skill_types", "Meta")
        || json_str_list_contains(json, "skill_types", "Invocation")
        || (json_str_list_contains(json, "skill_types", "Triggers") && !is_warcry);
    let is_inbuilt_trigger = (json_str_list_contains(json, "skill_types", "Triggered")
        || json_str_list_contains(json, "skill_types", "InbuiltTrigger"))
        && !is_warcry
        && !has_travel;

    if is_trigger_flag || is_meta_or_invocation || is_inbuilt_trigger {
        caps.is_triggered_or_meta = true;
    }

    if json_str_list_contains(json, "skill_types", "NoAttackOrCastTime") && !is_warcry {
        caps.no_attack_or_cast_time = true;
    }
}

fn parse_role_and_loop_secs(raw_role: &str, group: &SkillGroup) -> (String, Option<f64>) {
    let lower = raw_role.to_ascii_lowercase();
    if let Some((base, suffix)) = lower.split_once(':') {
        let secs = parse_seconds_token(suffix);
        return (base.trim().to_string(), secs);
    }
    // Also inspect gem notes or group label for an explicit `loop:<N>s` hint.
    let note_secs = group.gems.iter().find_map(|g| {
        g.note
            .as_deref()
            .and_then(extract_loop_seconds_hint)
    }).or_else(|| group.label.as_deref().and_then(extract_loop_seconds_hint));
    (lower, note_secs)
}

fn extract_loop_seconds_hint(text: &str) -> Option<f64> {
    let lower = text.to_ascii_lowercase();
    for tok in lower.split_whitespace() {
        if let Some(rest) = tok.strip_prefix("loop:")
            && let Some(s) = parse_seconds_token(rest)
        {
            return Some(s);
        }
    }
    None
}

fn parse_seconds_token(raw: &str) -> Option<f64> {
    let trimmed = raw.trim().trim_end_matches("secs").trim_end_matches("sec").trim_end_matches('s');
    trimmed.parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0)
}
