use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::db::IndexDb;

#[derive(Debug, Clone)]
pub(super) struct DbBaseRow {
    pub(super) name: String,
    pub(super) item_type: String,
    pub(super) sub_type: Option<String>,
    pub(super) req_level: u8,
    pub(super) hidden: bool,
}

#[derive(Debug, Deserialize)]
struct RawBaseJson {
    #[serde(default)]
    name: String,
    #[serde(rename = "type", default)]
    item_type: String,
    #[serde(default)]
    sub_type: Option<String>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    req: Option<RawBaseReq>,
}

#[derive(Debug, Deserialize)]
struct RawBaseReq {
    #[serde(default)]
    level: Option<u8>,
}

#[derive(Debug, Deserialize)]
struct RawUniqueJson {
    #[serde(default)]
    name: String,
    #[serde(default)]
    base_name: Option<String>,
}

pub(super) struct DbFilterCatalog {
    pub(super) bases: Vec<DbBaseRow>,
    pub(super) by_name_lower: HashMap<String, usize>,
    pub(super) unique_to_base: HashMap<String, String>,
}

pub(super) fn load_db_bases_and_uniques(db: &IndexDb) -> Result<DbFilterCatalog> {
    let mut bases = Vec::new();
    let mut by_name_lower = HashMap::new();
    {
        let mut stmt = db
            .connection()
            .prepare("SELECT json FROM entities WHERE kind = 'base'")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for row in rows {
            let raw = row?;
            let Ok(parsed) = serde_json::from_str::<RawBaseJson>(&raw) else {
                continue;
            };
            if parsed.name.trim().is_empty() || parsed.item_type.trim().is_empty() {
                continue;
            }
            let idx = bases.len();
            by_name_lower.insert(parsed.name.trim().to_ascii_lowercase(), idx);
            bases.push(DbBaseRow {
                name: parsed.name,
                item_type: parsed.item_type,
                sub_type: parsed.sub_type,
                req_level: parsed.req.and_then(|r| r.level).unwrap_or(1),
                hidden: parsed.hidden,
            });
        }
    }

    let mut unique_to_base = HashMap::new();
    {
        let mut stmt = db
            .connection()
            .prepare("SELECT json FROM entities WHERE kind = 'unique'")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for row in rows {
            let raw = row?;
            let Ok(parsed) = serde_json::from_str::<RawUniqueJson>(&raw) else {
                continue;
            };
            if let Some(base) = parsed.base_name.filter(|s| !s.trim().is_empty()) {
                unique_to_base.insert(parsed.name.trim().to_ascii_lowercase(), base);
            }
        }
    }

    Ok(DbFilterCatalog {
        bases,
        by_name_lower,
        unique_to_base,
    })
}

pub(super) fn is_droppable_upgrade_base(row: &DbBaseRow) -> bool {
    if row.hidden {
        return false;
    }
    let lower = row.name.to_ascii_lowercase();
    !lower.starts_with("runeforged ")
        && !lower.starts_with("golden ")
        && !row.item_type.eq_ignore_ascii_case("Fishing Rod")
        && !row.item_type.eq_ignore_ascii_case("Prospero's Coin")
}

pub(super) fn is_weapon_or_offhand_type(item_type: &str) -> bool {
    matches!(
        item_type,
        "Bow"
            | "Crossbow"
            | "Claw"
            | "Dagger"
            | "Flail"
            | "Focus"
            | "One Hand Axe"
            | "One Hand Mace"
            | "One Hand Sword"
            | "Quiver"
            | "Sceptre"
            | "Shield"
            | "Spear"
            | "Staff"
            | "Talisman"
            | "Trap"
            | "Two Hand Axe"
            | "Two Hand Mace"
            | "Two Hand Sword"
            | "Wand"
    )
}

pub(super) fn is_armour_type(item_type: &str) -> bool {
    matches!(item_type, "Body Armour" | "Helmet" | "Gloves" | "Boots")
}

pub(super) fn poe2_filter_class_name(
    item_type: &str,
    sub_type: Option<&str>,
) -> Option<&'static str> {
    match item_type {
        "Bow" => Some("Bows"),
        "Crossbow" => Some("Crossbows"),
        "Claw" => Some("Claws"),
        "Dagger" => Some("Daggers"),
        "Flail" => Some("Flails"),
        "Focus" => Some("Foci"),
        "One Hand Axe" => Some("One Hand Axes"),
        "One Hand Mace" => Some("One Hand Maces"),
        "One Hand Sword" => Some("One Hand Swords"),
        "Quiver" => Some("Quivers"),
        "Sceptre" => Some("Sceptres"),
        "Shield" => {
            if sub_type.is_some_and(|s| s.eq_ignore_ascii_case("Evasion")) {
                Some("Bucklers")
            } else {
                Some("Shields")
            }
        }
        "Spear" => Some("Spears"),
        "Staff" => {
            if sub_type.is_some_and(|s| s.eq_ignore_ascii_case("Warstaff")) {
                Some("Quarterstaves")
            } else {
                Some("Staves")
            }
        }
        "Talisman" => Some("Talismans"),
        "Trap" => Some("Traps"),
        "Two Hand Axe" => Some("Two Hand Axes"),
        "Two Hand Mace" => Some("Two Hand Maces"),
        "Two Hand Sword" => Some("Two Hand Swords"),
        "Wand" => Some("Wands"),
        "Body Armour" => Some("Body Armours"),
        "Helmet" => Some("Helmets"),
        "Gloves" => Some("Gloves"),
        "Boots" => Some("Boots"),
        _ => None,
    }
}

pub(super) fn quote_list(items: &[String]) -> String {
    items
        .iter()
        .map(|s| format!("\"{}\"", s.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn select_level_bases(
    bases: &[DbBaseRow],
    target_type: &str,
    target_sub_type: Option<&str>,
    level: u8,
) -> Vec<String> {
    let mut matching: Vec<&DbBaseRow> = bases
        .iter()
        .filter(|b| {
            is_droppable_upgrade_base(b)
                && b.item_type.eq_ignore_ascii_case(target_type)
                && match target_sub_type {
                    Some(sub) => b
                        .sub_type
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(sub)),
                    None => b.sub_type.is_none(),
                }
        })
        .collect();
    matching.sort_by(|a, b| {
        b.req_level
            .cmp(&a.req_level)
            .then_with(|| a.name.cmp(&b.name))
    });

    let (min_lvl, max_lvl) = if level >= 65 {
        (55u8, 100u8)
    } else {
        (level.saturating_sub(14), level.saturating_add(12))
    };

    let mut picked: Vec<String> = matching
        .iter()
        .filter(|b| b.req_level >= min_lvl && b.req_level <= max_lvl)
        .map(|b| b.name.clone())
        .collect();
    if picked.is_empty() {
        picked = matching.iter().take(8).map(|b| b.name.clone()).collect();
    } else if picked.len() > 16 {
        picked.truncate(16);
    }
    picked.sort();
    picked.dedup();
    picked
}

/// Validate PoE 2 `.filter` syntax (block headers, known keywords, balanced quotes, RGBA/font ranges).
pub fn validate_filter_syntax(text: &str) -> Result<()> {
    const VALID_KEYWORDS: &[&str] = &[
        "Rarity",
        "BaseType",
        "Class",
        "ItemLevel",
        "AreaLevel",
        "DropLevel",
        "Quality",
        "GemLevel",
        "Sockets",
        "Corrupted",
        "SetFontSize",
        "SetTextColor",
        "SetBorderColor",
        "SetBackgroundColor",
        "PlayAlertSound",
        "PlayEffect",
        "MinimapIcon",
        "Continue",
    ];
    let mut in_block = false;
    let mut block_count = 0usize;
    for (idx, raw_line) in text.lines().enumerate() {
        let lineno = idx + 1;
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line == "Show" || line == "Hide" {
            in_block = true;
            block_count += 1;
            continue;
        }
        if !in_block {
            bail!("filter line {lineno} appears outside a Show/Hide block: {line}");
        }
        if line.chars().filter(|&c| c == '"').count() % 2 != 0 {
            bail!("filter line {lineno} has unbalanced double quotes: {line}");
        }
        let mut parts = line.split_whitespace();
        let keyword = parts.next().unwrap_or("");
        if !VALID_KEYWORDS.contains(&keyword) {
            bail!("filter line {lineno} uses unsupported keyword '{keyword}'");
        }
        if keyword == "SetFontSize" {
            let size: u32 = parts
                .next()
                .ok_or_else(|| anyhow::anyhow!("filter line {lineno}: missing SetFontSize value"))?
                .parse()
                .with_context(|| format!("filter line {lineno}: invalid SetFontSize"))?;
            if !(18..=45).contains(&size) {
                bail!("filter line {lineno}: SetFontSize {size} out of PoE 2 range 18..=45");
            }
        } else if matches!(
            keyword,
            "SetTextColor" | "SetBorderColor" | "SetBackgroundColor"
        ) {
            let nums: Vec<u16> = parts
                .map(|tok| tok.parse::<u16>())
                .collect::<std::result::Result<_, _>>()
                .with_context(|| format!("filter line {lineno}: invalid RGBA component"))?;
            if !(3..=4).contains(&nums.len()) || nums.iter().any(|&v| v > 255) {
                bail!("filter line {lineno}: invalid RGBA values {nums:?}");
            }
        }
    }
    if block_count == 0 {
        bail!("filter text contains zero Show/Hide rule blocks");
    }
    Ok(())
}

pub(super) fn format_show_block(title: &str, lines: &[&str]) -> String {
    let mut block = format!("# {title}\nShow\n");
    for l in lines {
        block.push_str("    ");
        block.push_str(l);
        block.push('\n');
    }
    block
}

pub(super) fn append_standard_blocks(blocks: &mut Vec<String>, is_endgame: bool) {
    let jewel_rarity = if is_endgame {
        "Rarity >= Rare"
    } else {
        "Rarity >= Magic"
    };
    blocks.push(format_show_block(
        "Jewellery & Jewels",
        &[
            jewel_rarity,
            "Class == \"Rings\" \"Amulets\" \"Belts\" \"Jewels\"",
            "SetFontSize 36",
            "SetTextColor 240 210 120 255",
            "SetBorderColor 200 165 70 255",
            "SetBackgroundColor 28 22 10 235",
        ],
    ));
    blocks.push(format_show_block(
        "Waystones & Endgame Maps",
        &[
            "Class == \"Waystones\"",
            "SetFontSize 40",
            "SetTextColor 255 120 120 255",
            "SetBorderColor 255 90 90 255",
            "SetBackgroundColor 42 12 12 240",
            "PlayAlertSound 4 280",
            "PlayEffect Red",
            "MinimapIcon 1 Red Square",
        ],
    ));
    blocks.push(format_show_block(
        "Currency & Quest Items",
        &[
            "Class == \"Stackable Currency\" \"Quest Items\"",
            "SetFontSize 36",
            "SetTextColor 235 205 145 255",
            "SetBorderColor 180 150 95 230",
        ],
    ));
    blocks.push(format_show_block(
        "Safe Fallback (Unmatched Items)",
        &["SetFontSize 30"],
    ));
}
