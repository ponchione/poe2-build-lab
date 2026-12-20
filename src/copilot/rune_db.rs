use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::db::IndexDb;

use super::clipboard_filter::starts_with_ascii_ci;
use super::item_text::extract_base_type;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedSocketable {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_req: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub raw_effect_lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuneSlotMod {
    pub slot_category: String,
    pub mod_type: String,
    pub lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bonded: Vec<String>,
    #[serde(default)]
    pub local_mod: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_req: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default = "default_true")]
    pub can_socket_in_unique_items: bool,
    #[serde(default = "default_true")]
    pub can_socket_in_corrupted_sanctified: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbRuneRecord {
    pub id: String,
    pub name: String,
    pub mod_type: String,
    pub slots: BTreeMap<String, RuneSlotMod>,
    pub coverage_verified: bool,
    pub cov_partial: i64,
    pub cov_none: i64,
}

#[derive(Debug, Clone)]
pub(super) struct BaseAugmentInfo {
    pub(super) base_name: String,
    pub(super) broad_type: Option<String>,
    pub(super) specific_type: String,
}

#[derive(Deserialize)]
#[serde(default)]
struct DbRuneSlotJson {
    lines: Vec<String>,
    bonded: Vec<String>,
    local_mod: bool,
    level_req: Option<u32>,
    limit: Option<u32>,
    #[serde(rename = "type")]
    mod_type: Option<String>,
    #[serde(default = "default_true")]
    can_socket_in_unique_items: bool,
    #[serde(default = "default_true")]
    can_socket_in_corrupted_sanctified: bool,
}

impl Default for DbRuneSlotJson {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            bonded: Vec::new(),
            local_mod: false,
            level_req: None,
            limit: None,
            mod_type: None,
            can_socket_in_unique_items: true,
            can_socket_in_corrupted_sanctified: true,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct DbRuneJson {
    mod_type: Option<String>,
    slots: BTreeMap<String, DbRuneSlotJson>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct DbBaseJson {
    #[serde(rename = "type")]
    item_type: String,
    sub_type: Option<String>,
    tags: Vec<String>,
    weapon: Option<JsonValue>,
    armour: Option<JsonValue>,
}

/// Look up a Rune, Soul Core, Idol, Abyssal Eye, or Congealed Mist in `data/poe2.db`
/// (`kind = 'mod' AND scope = 'Runes'`).
pub fn lookup_rune_in_db(db: &IndexDb, name: &str) -> Option<DbRuneRecord> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut stmt = db
        .connection()
        .prepare_cached(
            "SELECT id, name, json, cov_partial, cov_none FROM entities \
             WHERE kind = 'mod' AND scope = 'Runes' \
               AND (id = ?1 COLLATE NOCASE OR name = ?1 COLLATE NOCASE) \
             LIMIT 1",
        )
        .ok()?;
    let (id, db_name, raw_json, cov_partial, cov_none) = stmt
        .query_row([trimmed], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })
        .ok()?;

    let parsed: DbRuneJson = serde_json::from_str(&raw_json).ok()?;
    let mod_type = parsed.mod_type.unwrap_or_else(|| "Rune".to_string());
    let mut slots = BTreeMap::new();
    for (slot_key, s) in parsed.slots {
        let key_lower = slot_key.to_ascii_lowercase();
        slots.insert(
            key_lower.clone(),
            RuneSlotMod {
                slot_category: key_lower,
                mod_type: s.mod_type.unwrap_or_else(|| mod_type.clone()),
                lines: s.lines,
                bonded: s.bonded,
                local_mod: s.local_mod,
                level_req: s.level_req,
                limit: s.limit,
                can_socket_in_unique_items: s.can_socket_in_unique_items,
                can_socket_in_corrupted_sanctified: s.can_socket_in_corrupted_sanctified,
            },
        );
    }

    Some(DbRuneRecord {
        id,
        name: db_name,
        mod_type,
        slots,
        coverage_verified: cov_partial == 0 && cov_none == 0,
        cov_partial,
        cov_none,
    })
}

/// Resolve an equipped item's base in `data/poe2.db` (`kind = 'base'`) and derive its
/// PoB2 `ItemClass:GetSocketedAugmentTypes()` broad and specific slot categories.
pub(super) fn resolve_item_augment_info(db: &IndexDb, item_raw: &str) -> Option<BaseAugmentInfo> {
    let candidate_base = extract_base_type(item_raw)?;
    let candidate_base = candidate_base.trim();
    if candidate_base.is_empty() {
        return None;
    }

    let mut stmt = db
        .connection()
        .prepare_cached(
            "SELECT name, json FROM entities WHERE kind = 'base' AND scope = '' \
             AND name = ?1 COLLATE NOCASE LIMIT 1",
        )
        .ok()?;
    let (base_name, raw_json) = stmt
        .query_row([candidate_base], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .ok()?;
    let b: DbBaseJson = serde_json::from_str(&raw_json).ok()?;

    let item_type = b.item_type.trim().to_ascii_lowercase();
    let sub_type = b.sub_type.as_deref().map(|s| s.trim().to_ascii_lowercase());
    let has_caster_tag = b.tags.iter().any(|t| {
        t.eq_ignore_ascii_case("wand")
            || t.eq_ignore_ascii_case("staff")
            || t.eq_ignore_ascii_case("sceptre")
    }) || matches!(item_type.as_str(), "wand" | "staff" | "sceptre");

    let broad_type = if b.weapon.is_some() {
        Some("weapon".to_string())
    } else if b.armour.is_some() {
        Some("armour".to_string())
    } else if has_caster_tag {
        Some("caster".to_string())
    } else {
        None
    };

    let specific_type = if sub_type.as_deref() == Some("warstaff") {
        "quarterstaff".to_string()
    } else if item_type == "shield" {
        match sub_type.as_deref() {
            Some("armour") => "tower shield".to_string(),
            Some("evasion") => "buckler".to_string(),
            Some("armour/evasion") => "targe".to_string(),
            Some("armour/energy shield") => "crest shield".to_string(),
            _ => item_type,
        }
    } else {
        item_type
    };

    let override_type = item_raw.lines().find_map(|line| {
        let lower = line.trim().to_ascii_lowercase();
        lower
            .strip_prefix("this item gains bonuses from socketed items as though it was a ")
            .or_else(|| {
                lower.strip_prefix("this item gains bonuses from socketed items as though it was ")
            })
            .map(|rest| rest.trim().to_string())
    });

    if let Some(ov) = override_type {
        return Some(BaseAugmentInfo {
            base_name,
            broad_type: Some("armour".to_string()),
            specific_type: ov,
        });
    }

    Some(BaseAugmentInfo {
        base_name,
        broad_type,
        specific_type,
    })
}

pub(super) fn match_rune_slot_mod<'a>(
    rune: &'a DbRuneRecord,
    info: &BaseAugmentInfo,
) -> Option<&'a RuneSlotMod> {
    if let Some(m) = rune.slots.get(&info.specific_type) {
        return Some(m);
    }
    if matches!(
        info.specific_type.as_str(),
        "one hand sword" | "two hand sword"
    ) && let Some(m) = rune.slots.get("sword")
    {
        return Some(m);
    }
    info.broad_type
        .as_deref()
        .and_then(|broad| rune.slots.get(broad))
}

/// Inject or replace a rune on an equipped item's raw text for headless PoB2 Tier A simulation.
/// Returns `(mutated_raw, socket_mode, replaced_rune)`.
pub fn apply_rune_to_item_raw(
    item_raw: &str,
    rune_name: &str,
    applied_lines: &[String],
) -> (String, String, Option<String>) {
    let lines: Vec<String> = item_raw
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .lines()
        .map(ToOwned::to_owned)
        .collect();

    let rune_header_indices: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| starts_with_ascii_ci(l.trim(), "rune:").then_some(i))
        .collect();

    if !rune_header_indices.is_empty() {
        let mut out = lines;
        if let Some(&empty_idx) = rune_header_indices
            .iter()
            .find(|&&i| out[i].trim()[5..].trim().eq_ignore_ascii_case("none"))
        {
            out[empty_idx] = format!("Rune: {rune_name}");
            return (out.join("\n"), "open_socket".to_string(), None);
        }
        let target_idx = *rune_header_indices.last().expect("non-empty");
        let old = out[target_idx].trim()[5..].trim().to_string();
        out[target_idx] = format!("Rune: {rune_name}");
        return (out.join("\n"), "replace_rune".to_string(), Some(old));
    }

    let existing_rune_mod_indices: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            let t = l.trim();
            let lower = t.to_ascii_lowercase();
            (lower.contains("{rune}") || lower.ends_with("(rune)")).then_some(i)
        })
        .collect();

    let socket_count = lines
        .iter()
        .find_map(|l| {
            let t = l.trim();
            starts_with_ascii_ci(t, "sockets:").then(|| {
                t["sockets:".len()..]
                    .split_whitespace()
                    .filter(|tok| tok.eq_ignore_ascii_case("s"))
                    .count()
            })
        })
        .unwrap_or(0);

    if !existing_rune_mod_indices.is_empty() {
        let is_game_fmt = lines.iter().any(|l| l.trim().starts_with("--------"));
        let formatted: Vec<String> = applied_lines
            .iter()
            .map(|l| {
                if is_game_fmt {
                    format!("{l} (rune)")
                } else {
                    format!("{{rune}}{l}")
                }
            })
            .collect();
        let mut out = lines;
        if socket_count > existing_rune_mod_indices.len() {
            let insert_at = *existing_rune_mod_indices.last().expect("non-empty") + 1;
            let added = formatted.len() as isize;
            for (off, fl) in formatted.into_iter().enumerate() {
                out.insert(insert_at + off, fl);
            }
            adjust_implicits_header(&mut out, added);
            return (out.join("\n"), "open_socket".to_string(), None);
        }
        let replace_idx = *existing_rune_mod_indices.last().expect("non-empty");
        let old = out.remove(replace_idx);
        let delta = formatted.len() as isize - 1;
        for (off, fl) in formatted.into_iter().enumerate() {
            out.insert(replace_idx + off, fl);
        }
        adjust_implicits_header(&mut out, delta);
        return (out.join("\n"), "replace_rune".to_string(), Some(old));
    }

    let mut out = lines;
    if let Some(sock_idx) = out
        .iter()
        .position(|l| starts_with_ascii_ci(l.trim(), "sockets:"))
    {
        let total = socket_count.max(1);
        out.insert(sock_idx + 1, format!("Rune: {rune_name}"));
        for extra in 1..total {
            out.insert(sock_idx + 1 + extra, "Rune: None".to_string());
        }
        return (out.join("\n"), "open_socket".to_string(), None);
    }

    let insert_at = out
        .iter()
        .position(|l| starts_with_ascii_ci(l.trim(), "implicits:"))
        .or_else(|| out.iter().position(|l| l.trim().starts_with("--------")))
        .unwrap_or(out.len());
    out.insert(insert_at, "Sockets: S".to_string());
    out.insert(insert_at + 1, format!("Rune: {rune_name}"));
    (out.join("\n"), "simulated_socket".to_string(), None)
}

fn adjust_implicits_header(lines: &mut [String], delta: isize) {
    if delta == 0 {
        return;
    }
    if let Some(imp) = lines
        .iter_mut()
        .find(|l| starts_with_ascii_ci(l.trim(), "implicits:"))
        && let Ok(cur) = imp.trim()["implicits:".len()..].trim().parse::<isize>()
    {
        let next = (cur + delta).max(0);
        *imp = format!("Implicits: {next}");
    }
}
