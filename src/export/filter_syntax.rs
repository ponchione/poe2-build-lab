use std::ops::RangeInclusive;

use anyhow::{Context, Result, bail};

/// Item classes that go in a gear slot and normally have at most two rune sockets.
pub(super) const TWO_SOCKET_CLASSES: &[&str] = &[
    "Body Armours",
    "Bows",
    "Crossbows",
    "Quarterstaves",
    "Staves",
    "Talismans",
    "Traps",
    "Two Hand Axes",
    "Two Hand Maces",
    "Two Hand Swords",
];

/// Item classes that go in a gear slot and normally have at most one rune socket.
pub(super) const ONE_SOCKET_CLASSES: &[&str] = &[
    "Boots",
    "Bucklers",
    "Claws",
    "Crest Shields",
    "Daggers",
    "Flails",
    "Foci",
    "Gloves",
    "Helmets",
    "One Hand Axes",
    "One Hand Maces",
    "One Hand Swords",
    "Sceptres",
    "Spears",
    "Targes",
    "Tower Shields",
    "Wands",
];

/// Item classes that go in a gear slot and have no rune sockets.
pub(super) const SOCKETLESS_CLASSES: &[&str] = &["Amulets", "Belts", "Quivers", "Rings"];

/// Every other item class the generated filter names, spelled as in the client's ItemClasses table.
const OTHER_CLASSES: &[&str] = &[
    "Augment",
    "Breachstones",
    "Charms",
    "Coin",
    "Expedition Logbook",
    "Expedition Logbooks",
    "Incubators",
    "Incursion Items",
    "Inscribed Ultimatum",
    "Instance Local Items",
    "Jewels",
    "Life Flasks",
    "Mana Flasks",
    "Map Fragments",
    "Omen",
    "Pinnacle Keys",
    "Quest Items",
    "Relics",
    "Sanctified Relics",
    "Skill Gems",
    "Stackable Currency",
    "Support Gems",
    "Tablet",
    "Trial Coins",
    "Vault Keys",
    "Waystones",
    "Wombgifts",
];

const COLOURS: &[&str] = &[
    "Red", "Green", "Blue", "Brown", "White", "Yellow", "Cyan", "Grey", "Orange", "Pink", "Purple",
];
const SHAPES: &[&str] = &[
    "Circle",
    "Diamond",
    "Hexagon",
    "Square",
    "Star",
    "Triangle",
    "Cross",
    "Moon",
    "Raindrop",
    "Kite",
    "Pentagon",
    "UpsideDownHouse",
];

/// Checks a `.filter` against the subset of the client's syntax the generator uses: keywords,
/// argument counts and ranges, class names, quoting, and rules that an earlier one makes
/// unreachable. The client drops the whole filter over a single bad line.
pub fn validate_filter_syntax(text: &str) -> Result<()> {
    let mut blocks = 0usize;
    let mut conditions = 1usize;
    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = || format!("filter line {}: {line}", idx + 1);
        if line == "Show" || line == "Hide" {
            if conditions == 0 {
                bail!(
                    "{} can never match after a rule that matches everything",
                    at()
                );
            }
            blocks += 1;
            conditions = 0;
            continue;
        }
        if blocks == 0 {
            bail!("{} is outside a Show/Hide block", at());
        }
        let args = split_args(line).with_context(at)?;
        conditions += usize::from(check_line(&args).with_context(at)?);
    }
    if blocks == 0 {
        bail!("filter has no Show/Hide blocks");
    }
    Ok(())
}

fn split_args(line: &str) -> Result<Vec<&str>> {
    if !line.matches('"').count().is_multiple_of(2) {
        bail!("unbalanced double quotes");
    }
    Ok(line
        .split('"')
        .enumerate()
        .flat_map(|(i, part)| match i % 2 {
            1 => vec![part],
            _ => part.split_whitespace().collect(),
        })
        .collect())
}

/// Checks one line inside a block. Returns `true` when it is a condition rather than a style.
fn check_line(args: &[&str]) -> Result<bool> {
    let (keyword, args) = args.split_first().context("empty line")?;
    match *keyword {
        "ItemLevel" | "AreaLevel" => number(operand(args)?, 1..=100)?,
        "Quality" | "Sockets" => number(operand(args)?, 0..=100)?,
        "StackSize" => number(operand(args)?, 1..=1_000_000)?,
        "GemLevel" => number(operand(args)?, 1..=40)?,
        "WaystoneTier" => number(operand(args)?, 1..=16)?,
        "UnidentifiedItemTier" => number(operand(args)?, 1..=5)?,
        "Rarity" => one_of(operand(args)?, &["Normal", "Magic", "Rare", "Unique"])?,
        "BaseType" | "Class" => {
            let names = args.strip_prefix(&["=="]).unwrap_or(args);
            if names.is_empty() || names.iter().any(|n| n.trim().is_empty()) {
                bail!("needs at least one name");
            }
            if *keyword == "Class"
                && let Some(unknown) = names.iter().find(|n| {
                    ![
                        TWO_SOCKET_CLASSES,
                        ONE_SOCKET_CLASSES,
                        SOCKETLESS_CLASSES,
                        OTHER_CLASSES,
                    ]
                    .iter()
                    .any(|known| known.contains(n))
                })
            {
                bail!("the game has no item class '{unknown}'");
            }
        }
        _ => {
            check_style(keyword, args)?;
            return Ok(false);
        }
    }
    Ok(true)
}

fn check_style(keyword: &str, args: &[&str]) -> Result<()> {
    match (keyword, args) {
        ("SetFontSize", [size]) => number(size, 1..=45),
        ("SetTextColor" | "SetBorderColor" | "SetBackgroundColor", rgba)
            if (3..=4).contains(&rgba.len()) =>
        {
            rgba.iter().try_for_each(|v| number(v, 0..=255))
        }
        ("PlayAlertSound", [id, volume]) => {
            number(id, 1..=16)?;
            number(volume, 0..=300)
        }
        ("PlayEffect", [colour]) => one_of(colour, COLOURS),
        ("MinimapIcon", [size, colour, shape]) => {
            number(size, 0..=2)?;
            one_of(colour, COLOURS)?;
            one_of(shape, SHAPES)
        }
        ("DisableDropSound", [flag]) => one_of(flag, &["True", "False"]),
        _ => bail!("unsupported keyword or argument count"),
    }
}

fn operand<'a>(args: &[&'a str]) -> Result<&'a str> {
    match args {
        [value] => Ok(value),
        ["<" | "<=" | "==" | ">=" | ">", value] => Ok(value),
        _ => bail!("needs an optional comparison and one value"),
    }
}

fn number(value: &str, range: RangeInclusive<u32>) -> Result<()> {
    let parsed: u32 = value
        .parse()
        .with_context(|| format!("'{value}' is not a number"))?;
    if !range.contains(&parsed) {
        bail!("{parsed} is outside {}..={}", range.start(), range.end());
    }
    Ok(())
}

fn one_of(value: &str, allowed: &[&str]) -> Result<()> {
    if !allowed.contains(&value) {
        bail!("'{value}' is not one of {}", allowed.join(", "));
    }
    Ok(())
}
