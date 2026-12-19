use anyhow::Result;

use crate::buildspec::{BuildSpec, ConfigValue, SkillGroup};
use crate::db::IndexDb;

use super::db_cache::GuardrailDbCache;
use super::pass5_resources::primary_skill_group_for_ws;

/// Honest mid-range combat distance (5.5m = 55 PoB2 units) used when a ranged Projectile/Bow
/// build leaves `config.enemyDistance` unset: outside `within 2m` and `Close Combat` (`<= 3.5m`)
/// proximity bonuses, inside `further than 6m` sniper bonuses, and just beyond the 5.25m
/// Point Blank / Far Shot crossover so ranged builds do not receive melee-range PoB bias.
pub const DEFAULT_RANGED_ENEMY_DISTANCE: i64 = 55;

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct GroupDbCapabilities {
    pub(crate) is_persistent: bool,
    pub(crate) is_aura: bool,
    pub(crate) is_herald: bool,
    pub(crate) is_movement: bool,
    pub(crate) is_triggered_or_meta: bool,
    pub(crate) no_attack_or_cast_time: bool,
    pub(crate) is_ranged_projectile: bool,
    pub(crate) is_melee: bool,
}

impl GroupDbCapabilities {
    pub(crate) fn merge_from(&mut self, other: Self) {
        self.is_persistent |= other.is_persistent;
        self.is_aura |= other.is_aura;
        self.is_herald |= other.is_herald;
        self.is_movement |= other.is_movement;
        self.is_triggered_or_meta |= other.is_triggered_or_meta;
        self.no_attack_or_cast_time |= other.no_attack_or_cast_time;
        self.is_ranged_projectile |= other.is_ranged_projectile;
        self.is_melee |= other.is_melee;
    }
}

pub(crate) fn inspect_all_group_capabilities(
    spec: &BuildSpec,
    db: &IndexDb,
) -> Result<Vec<Option<GroupDbCapabilities>>> {
    let cache = GuardrailDbCache::load_or_cached(db)?;
    Ok(spec
        .skills
        .iter()
        .map(|g| g.enabled.then(|| inspect_group_caps_cached(g, &cache)))
        .collect())
}

pub(crate) fn non_persistent_maintenance_group_indices_from_caps(
    spec: &BuildSpec,
    caps: &[Option<GroupDbCapabilities>],
) -> Vec<usize> {
    let mut out = Vec::new();
    for (idx, group) in spec.skills.iter().enumerate() {
        if !group.enabled {
            continue;
        }
        let (role_base, explicit_secs) = parse_role_and_loop_secs(group.role.trim(), group);
        let is_persistent = caps
            .get(idx)
            .copied()
            .flatten()
            .is_some_and(|c| c.is_persistent);
        if matches!(
            role_base.as_str(),
            "maintenance_buff" | "maintenance" | "maintenance_loop" | "buff"
        ) && explicit_secs.is_none()
            && !is_persistent
        {
            out.push(idx + 1);
        }
    }
    out
}

/// Scans all enabled gems in `group` against `data/poe2.db` (`gem`, `skill`, and `support`),
/// ignoring support gems for persistent/aura/herald/movement flags so supports like
/// `SupportGemClarity` cannot mask active skills, while still recognizing trigger supports and
/// multi-gem meta setups like `[Fireball, Cast on Critical]`.
pub(crate) fn inspect_group_db_capabilities(
    group: &SkillGroup,
    db: &IndexDb,
) -> Result<GroupDbCapabilities> {
    let cache = GuardrailDbCache::load_or_cached(db)?;
    Ok(inspect_group_caps_cached(group, &cache))
}

fn inspect_group_caps_cached(group: &SkillGroup, cache: &GuardrailDbCache) -> GroupDbCapabilities {
    let mut caps = GroupDbCapabilities::default();
    for gem in group.gems.iter().filter(|g| g.enabled) {
        let id_lower = gem.id.trim().to_ascii_lowercase();
        if let Some(entry) = cache.gem_caps_by_id_lower.get(&id_lower) {
            caps.merge_from(entry.caps);
            if let Some(ref ge_id) = entry.granted_effect_id_lower
                && let Some(skill_entry) = cache.skill_caps_by_id_lower.get(ge_id)
            {
                if entry.is_support {
                    caps.is_triggered_or_meta |= skill_entry.caps.is_triggered_or_meta;
                    caps.is_aura |= skill_entry.caps.is_aura;
                } else {
                    caps.merge_from(skill_entry.caps);
                }
            }
        }
        let skill_id = gem.skill_id.as_deref().unwrap_or("").trim();
        if !skill_id.is_empty()
            && let Some(skill_entry) = cache
                .skill_caps_by_id_lower
                .get(&skill_id.to_ascii_lowercase())
        {
            caps.merge_from(skill_entry.caps);
        }
    }
    caps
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

pub(crate) fn merge_support_capabilities(json: &serde_json::Value, caps: &mut GroupDbCapabilities) {
    if json_str_list_contains(json, "add_skill_types", "TriggersOtherSkill")
        || json_str_list_contains(json, "add_skill_types", "Triggers")
    {
        caps.is_triggered_or_meta = true;
    }
    if json_str_list_contains(json, "add_skill_types", "IsBlasphemy")
        || json_str_list_contains(json, "skill_types", "IsBlasphemy")
    {
        caps.is_aura = true;
        caps.is_persistent = true;
    }
}

pub(crate) fn merge_active_capabilities(json: &serde_json::Value, caps: &mut GroupDbCapabilities) {
    let is_warcry = json_str_list_contains(json, "tags", "warcry")
        || json_str_list_contains(json, "skill_types", "Warcry");
    let has_travel = json_str_list_contains(json, "tags", "travel")
        || json_str_list_contains(json, "skill_types", "Travel")
        || json_str_list_contains(json, "skill_types", "Movement");
    let is_manual_attack_or_totem = json_str_list_contains(json, "skill_types", "Totem")
        || json_str_list_contains(json, "skill_types", "Attack")
        || json_str_list_contains(json, "skill_types", "Slam")
        || json_str_list_contains(json, "skill_types", "Strike");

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
    let has_triggers_type = json_str_list_contains(json, "skill_types", "TriggersOtherSkill")
        || json_str_list_contains(json, "skill_types", "Triggers");
    let is_meta_or_invocation = json_str_list_contains(json, "tags", "meta")
        || json_str_list_contains(json, "tags", "invocation")
        || json_str_list_contains(json, "skill_types", "Meta")
        || json_str_list_contains(json, "skill_types", "Invocation")
        || (has_triggers_type && !is_warcry && !is_manual_attack_or_totem);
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

    let is_melee = json_str_list_contains(json, "tags", "melee")
        || json_str_list_contains(json, "skill_types", "Melee");
    let is_minion = json_str_list_contains(json, "tags", "minion")
        || json_str_list_contains(json, "skill_types", "CreatesMinion")
        || json_str_list_contains(json, "skill_types", "Minion");
    let ranged_only_weapons = json
        .get("weapon_types")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|arr| {
            !arr.is_empty()
                && arr.iter().all(|v| {
                    v.as_str().is_some_and(|s| {
                        s.eq_ignore_ascii_case("Bow") || s.eq_ignore_ascii_case("Crossbow")
                    })
                })
        });
    let has_projectile = json_str_list_contains(json, "tags", "projectile")
        || json_str_list_contains(json, "skill_types", "Projectile")
        || json_str_list_contains(json, "skill_types", "Bow")
        || json_str_list_contains(json, "skill_types", "CrossbowSkill")
        || ranged_only_weapons;
    if is_melee {
        caps.is_melee = true;
    }
    if has_projectile
        && !is_melee
        && !is_minion
        && !caps.is_persistent
        && !caps.is_aura
        && !caps.is_herald
    {
        caps.is_ranged_projectile = true;
    }
}

/// Returns true when the skill group's primary active skills are ranged Bow/Crossbow/Projectile
/// skills without Melee tags.
pub fn group_uses_ranged_projectile(group: &SkillGroup, db: &IndexDb) -> Result<bool> {
    let caps = inspect_group_db_capabilities(group, db)?;
    Ok(caps.is_ranged_projectile && !caps.is_melee)
}

/// Returns true when the build's primary boss/full-DPS scoring skill group(s) are ranged
/// Bow/Crossbow/Projectile skills without Melee skills.
pub fn spec_uses_ranged_projectile_primary(spec: &BuildSpec, db: &IndexDb) -> Result<bool> {
    let cache = GuardrailDbCache::load_or_cached(db)?;
    let boss_groups: Vec<&SkillGroup> = spec
        .skills
        .iter()
        .filter(|g| g.enabled && g.role.eq_ignore_ascii_case("boss"))
        .collect();
    let target_groups: Vec<&SkillGroup> = if !boss_groups.is_empty() {
        boss_groups
    } else {
        let full_dps_groups: Vec<&SkillGroup> = spec
            .skills
            .iter()
            .filter(|g| g.enabled && g.full_dps)
            .collect();
        if !full_dps_groups.is_empty() {
            full_dps_groups
        } else {
            let ws = spec.character.weapon_set.clamp(1, 3);
            let idx = primary_skill_group_for_ws(spec, ws);
            spec.skills
                .get(idx.saturating_sub(1))
                .filter(|g| g.enabled)
                .into_iter()
                .collect()
        }
    };
    let mut has_ranged = false;
    let mut has_melee = false;
    for group in target_groups {
        let caps = inspect_group_caps_cached(group, &cache);
        has_ranged |= caps.is_ranged_projectile;
        has_melee |= caps.is_melee;
    }
    Ok(has_ranged && !has_melee)
}

/// Applies [`DEFAULT_RANGED_ENEMY_DISTANCE`] when `spec.config` leaves `enemyDistance` unset and
/// the build's primary scoring skill is a ranged Bow/Crossbow/Projectile skill.
pub fn apply_default_ranged_enemy_distance(spec: &mut BuildSpec, db: &IndexDb) -> Result<bool> {
    if spec.config.contains_key("enemyDistance") {
        return Ok(false);
    }
    if spec_uses_ranged_projectile_primary(spec, db)? {
        spec.config.insert(
            "enemyDistance".to_string(),
            ConfigValue::Int(DEFAULT_RANGED_ENEMY_DISTANCE),
        );
        return Ok(true);
    }
    Ok(false)
}

/// Applies [`DEFAULT_RANGED_ENEMY_DISTANCE`] when `spec.config` leaves `enemyDistance` unset and
/// `group` is a ranged Bow/Crossbow/Projectile skill group.
pub fn apply_default_ranged_enemy_distance_for_group(
    spec: &mut BuildSpec,
    group: &SkillGroup,
    db: &IndexDb,
) -> Result<bool> {
    if spec.config.contains_key("enemyDistance") {
        return Ok(false);
    }
    if group_uses_ranged_projectile(group, db)? {
        spec.config.insert(
            "enemyDistance".to_string(),
            ConfigValue::Int(DEFAULT_RANGED_ENEMY_DISTANCE),
        );
        return Ok(true);
    }
    Ok(false)
}

pub(crate) fn parse_role_and_loop_secs(
    raw_role: &str,
    group: &SkillGroup,
) -> (String, Option<f64>) {
    let lower = raw_role.to_ascii_lowercase();
    if let Some((base, suffix)) = lower.split_once(':') {
        let secs = parse_seconds_token(suffix);
        return (base.trim().to_string(), secs);
    }
    let note_secs = group
        .gems
        .iter()
        .find_map(|g| g.note.as_deref().and_then(extract_loop_seconds_hint))
        .or_else(|| group.label.as_deref().and_then(extract_loop_seconds_hint));
    (lower, note_secs)
}

fn extract_loop_seconds_hint(text: &str) -> Option<f64> {
    text.to_ascii_lowercase()
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix("loop:").and_then(parse_seconds_token))
}

fn parse_seconds_token(raw: &str) -> Option<f64> {
    raw.trim()
        .trim_end_matches("secs")
        .trim_end_matches("sec")
        .trim_end_matches('s')
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
}
