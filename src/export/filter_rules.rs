use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result, bail};

use crate::db::IndexDb;
use crate::optimizer::GearTarget;

#[derive(Debug, Clone)]
pub(super) struct DbBaseRow {
    pub(super) name: String,
    pub(super) item_type: String,
    pub(super) sub_type: Option<String>,
    pub(super) req_level: u8,
    pub(super) hidden: bool,
}

pub(super) struct DbFilterCatalog {
    pub(super) bases: Vec<DbBaseRow>,
    pub(super) by_name_lower: HashMap<String, usize>,
    pub(super) unique_to_base: HashMap<String, String>,
}

pub(super) fn load_db_bases_and_uniques(db: &IndexDb) -> Result<DbFilterCatalog> {
    let mut bases = Vec::new();
    let mut by_name_lower = HashMap::new();
    let mut unique_to_base = HashMap::new();
    let mut stmt = db.connection().prepare(
        "SELECT kind, \
                COALESCE(json_extract(json, '$.name'), ''), \
                COALESCE(json_extract(json, '$.type'), ''), \
                json_extract(json, '$.sub_type'), \
                COALESCE(json_extract(json, '$.req.level'), 1), \
                COALESCE(json_extract(json, '$.hidden'), 0), \
                json_extract(json, '$.base_name') \
         FROM entities WHERE kind IN ('base', 'unique')",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, Option<String>>(6)?,
        ))
    })?;
    for row in rows {
        let (kind, name, item_type, sub_type, req_lvl, hidden, base_name) = row?;
        if kind == "base" {
            if name.trim().is_empty() || item_type.trim().is_empty() {
                continue;
            }
            let idx = bases.len();
            by_name_lower.insert(name.trim().to_ascii_lowercase(), idx);
            bases.push(DbBaseRow {
                name,
                item_type,
                sub_type,
                req_level: req_lvl.clamp(0, u8::MAX as i64) as u8,
                hidden: hidden != 0,
            });
        } else if let Some(base) = base_name.filter(|s| !s.trim().is_empty()) {
            unique_to_base.insert(name.trim().to_ascii_lowercase(), base);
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

const EQUIPMENT_CLASSES: &str = "Class == \"Amulets\" \"Belts\" \"Body Armours\" \"Boots\" \"Bows\" \
    \"Bucklers\" \"Crest Shields\" \"Crossbows\" \"Daggers\" \"Foci\" \"Gloves\" \"Helmets\" \
    \"One Hand Maces\" \"One Hand Swords\" \"Quarterstaves\" \"Quivers\" \"Rings\" \"Sceptres\" \
    \"Spears\" \"Staves\" \"Talismans\" \"Targes\" \"Tower Shields\" \"Traps\" \"Two Hand Maces\" \
    \"Two Hand Swords\" \"Wands\"";

/// Highlights the bases that beat what the character wears, rares louder than magic items, and
/// shrinks the other magic and normal equipment. Returns how many bases stand out.
pub(super) fn append_pickup_blocks(blocks: &mut Vec<String>, targets: &[GearTarget]) -> usize {
    let mut groups: [(&str, [&str; 3], BTreeMap<&str, bool>); 3] = [
        (
            "Weapons",
            ["255 230 120", "38 28 10", "Yellow Diamond"],
            BTreeMap::new(),
        ),
        (
            "Jewellery",
            ["255 170 235", "40 14 36", "Pink Circle"],
            BTreeMap::new(),
        ),
        (
            "Armour",
            ["165 235 165", "12 32 18", "Green Square"],
            BTreeMap::new(),
        ),
    ];
    for target in targets {
        let group = match target.slot.as_str() {
            s if s.starts_with("Weapon") => 0,
            "Amulet" | "Belt" | "Ring 1" | "Ring 2" | "Ring 3" => 1,
            _ => 2,
        };
        for pickup in &target.pickups {
            *groups[group].2.entry(pickup.name.as_str()).or_default() |= pickup.magic;
        }
    }
    for (name, [colour, background, icon], bases) in &groups {
        let text = format!("SetTextColor {colour} 255");
        let border = format!("SetBorderColor {colour} 255");
        let fill = format!("SetBackgroundColor {background} 245");
        for (rarity, wanted) in [
            ("Rare", bases.keys().copied().collect::<Vec<_>>()),
            (
                "Magic",
                bases.iter().filter(|(_, m)| **m).map(|(b, _)| *b).collect(),
            ),
        ] {
            if wanted.is_empty() {
                continue;
            }
            let wanted: Vec<String> = wanted.into_iter().map(str::to_string).collect();
            let rule = format!("Rarity == {rarity}");
            let base_types = format!("BaseType == {}", quote_list(&wanted));
            let beam = format!("PlayEffect {}", icon.split(' ').next().unwrap_or("White"));
            let (rare_icon, magic_icon) = (
                format!("MinimapIcon 0 {icon}"),
                format!("MinimapIcon 2 {icon}"),
            );
            let mut lines = vec![rule.as_str(), &base_types];
            if rarity == "Rare" {
                lines.extend(["SetFontSize 45", &text, &border, &fill]);
                lines.extend(["PlayAlertSound 1 250", &beam, &rare_icon]);
            } else {
                lines.extend(["SetFontSize 38", "SetTextColor 136 136 255 255"]);
                lines.extend([border.as_str(), &fill, &magic_icon]);
            }
            blocks.push(format_show_block(
                &format!("{name} Worth Picking Up ({rarity})"),
                &lines,
            ));
        }
    }
    blocks.push(format_show_block(
        "Other Magic and Normal Equipment",
        &[
            "Rarity <= Magic",
            EQUIPMENT_CLASSES,
            "SetFontSize 24",
            "SetBackgroundColor 0 0 0 120",
        ],
    ));
    groups.iter().map(|(_, _, bases)| bases.len()).sum()
}

/// Rules every filter ends with. Jewellery stands out here only when no measured pickups cover it.
pub(super) fn append_standard_blocks(
    blocks: &mut Vec<String>,
    is_endgame: bool,
    jewellery_covered: bool,
) {
    let jewel_rarity = if is_endgame {
        "Rarity >= Rare"
    } else {
        "Rarity >= Magic"
    };
    let (title, classes) = if jewellery_covered {
        ("Jewels", "Class == \"Jewels\"")
    } else {
        (
            "Jewellery & Jewels",
            "Class == \"Rings\" \"Amulets\" \"Belts\" \"Jewels\"",
        )
    };
    blocks.push(format_show_block(
        title,
        &[
            jewel_rarity,
            classes,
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
            "Class == \"Stackable Currency\" \"Augment\" \"Quest Items\"",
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
