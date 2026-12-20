use std::cmp::Reverse;

use crate::copilot::normalize_waystone_mod_line;
use crate::guardrails::starter_catalog::{DbBaseEntry, DbModEntry, StarterGearCatalog};

use super::item_affixes::{AffixKind, ItemAffix, ItemAffixes};

struct ExplicitLine {
    raw_idx: usize,
    fractured: bool,
    display: String,
    shape: String,
    nums: Vec<f64>,
}

type MultiMod<'a> = (&'a str, &'a DbModEntry, Vec<String>, Vec<Vec<(f64, f64)>>);
type SingleMod<'a> = (&'a str, &'a DbModEntry, String);

pub(super) fn parse_unheaded(
    lines: &[&str],
    start: usize,
    base: &DbBaseEntry,
    catalog: &StarterGearCatalog,
    plain_copy: bool,
) -> ItemAffixes {
    let mut explicit = Vec::new();
    for (raw_idx, raw_line) in lines.iter().enumerate().skip(start) {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed == "--------" {
            continue;
        }
        let (body, fractured, skip) = if plain_copy {
            let lower = trimmed.to_ascii_lowercase();
            let skip = lower.ends_with("(implicit)")
                || lower.ends_with("(rune)")
                || lower.ends_with("(enchant)");
            (trimmed, lower.ends_with("(fractured)"), skip)
        } else {
            strip_pob_tags(trimmed)
        };
        if skip {
            continue;
        }
        let (display, _, _) = normalize_waystone_mod_line(body);
        if display.is_empty() {
            continue;
        }
        let (shape, ranges) = shape_and_ranges(&display);
        let nums = ranges.into_iter().map(|(lo, _)| lo).collect();
        explicit.push(ExplicitLine {
            raw_idx,
            fractured,
            display,
            shape,
            nums,
        });
    }
    let (multi, single) = index_catalog_mods(base, catalog);
    let mut used = vec![false; explicit.len()];
    let mut affixes = Vec::new();
    for (group, entry, shapes, ranges) in &multi {
        let len = shapes.len();
        if len > explicit.len() {
            continue;
        }
        for s in 0..=explicit.len() - len {
            let slice = &explicit[s..s + len];
            if used[s..s + len].iter().any(|&u| u)
                || !slice.windows(2).all(|w| w[1].raw_idx == w[0].raw_idx + 1)
            {
                continue;
            }
            if slice
                .iter()
                .zip(shapes.iter().zip(ranges))
                .all(|(l, (sh, rs))| l.shape == *sh && values_in_ranges(&l.nums, rs))
            {
                used[s..s + len].fill(true);
                affixes.push(ItemAffix {
                    kind: if entry.is_prefix {
                        AffixKind::Prefix
                    } else {
                        AffixKind::Suffix
                    },
                    group: Some((*group).to_string()),
                    fractured: slice.iter().any(|l| l.fractured),
                    lines: slice[0].raw_idx..slice[len - 1].raw_idx + 1,
                    display: slice.iter().map(|l| l.display.clone()).collect(),
                });
                break;
            }
        }
    }
    for (_, line) in explicit.iter().enumerate().filter(|(p, _)| !used[*p]) {
        if let Some((group, entry, _)) = single.iter().find(|(_, _, sh)| *sh == line.shape) {
            affixes.push(ItemAffix {
                kind: if entry.is_prefix {
                    AffixKind::Prefix
                } else {
                    AffixKind::Suffix
                },
                group: Some((*group).to_string()),
                fractured: line.fractured,
                lines: line.raw_idx..line.raw_idx + 1,
                display: vec![line.display.clone()],
            });
        } else if !plain_copy {
            affixes.push(ItemAffix {
                kind: AffixKind::Unknown,
                group: None,
                fractured: line.fractured,
                lines: line.raw_idx..line.raw_idx + 1,
                display: vec![line.display.clone()],
            });
        }
    }
    affixes.sort_by_key(|a| a.lines.start);
    let insert_at = if plain_copy {
        affixes.last().map_or(lines.len(), |a| a.lines.end)
    } else {
        explicit.last().map_or(lines.len(), |l| l.raw_idx + 1)
    };
    ItemAffixes {
        locked: None,
        affixes,
        insert_at,
    }
}

fn index_catalog_mods<'a>(
    base: &DbBaseEntry,
    catalog: &'a StarterGearCatalog,
) -> (Vec<MultiMod<'a>>, Vec<SingleMod<'a>>) {
    let (mut multi, mut single) = (Vec::new(), Vec::new());
    for (group, tiers) in &catalog.mods_by_group {
        for entry in tiers.iter().filter(|m| m.spawn_weight(&base.tags) > 0) {
            if entry.lines.len() > 1 {
                let parsed: Vec<_> = entry
                    .lines
                    .iter()
                    .map(|l| shape_and_ranges(&normalize_waystone_mod_line(l).0))
                    .collect();
                let (shapes, ranges) = parsed.into_iter().unzip();
                multi.push((group.as_str(), entry, shapes, ranges));
            } else if let Some(l) = entry.lines.first() {
                single.push((group.as_str(), entry, line_shape(l)));
            }
        }
    }
    multi.sort_by(|a, b| {
        a.0.cmp(b.0)
            .then_with(|| Reverse(a.1.lines.len()).cmp(&Reverse(b.1.lines.len())))
            .then_with(|| a.1.level.cmp(&b.1.level))
            .then_with(|| a.1.id.cmp(&b.1.id))
    });
    single.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.id.cmp(&b.1.id)));
    (multi, single)
}

fn strip_pob_tags(mut s: &str) -> (&str, bool, bool) {
    let (mut fractured, mut skip) = (false, false);
    while let Some(rest) = s.strip_prefix('{') {
        let Some(end) = rest.find('}') else {
            break;
        };
        match rest[..end].trim().to_ascii_lowercase().as_str() {
            "enchant" | "rune" | "implicit" | "crafted" => skip = true,
            "fractured" => fractured = true,
            _ => {}
        }
        s = rest[end + 1..].trim_start();
    }
    (s, fractured, skip)
}

pub(super) fn line_shape(raw: &str) -> String {
    shape_and_ranges(&normalize_waystone_mod_line(raw).0).0
}

fn shape_and_ranges(line: &str) -> (String, Vec<(f64, f64)>) {
    let (mut shape, mut ranges, bytes, mut i) = (
        String::with_capacity(line.len()),
        Vec::new(),
        line.as_bytes(),
        0,
    );
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(close) = line[i + 1..].find(')')
            && let Some(pair) = parse_numeric_range(&line[i + 1..i + 1 + close])
        {
            shape.push('#');
            ranges.push(pair);
            i += close + 2;
            continue;
        }
        let neg = bytes[i] == b'-'
            && i + 1 < bytes.len()
            && bytes[i + 1].is_ascii_digit()
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric());
        if bytes[i].is_ascii_digit() || neg {
            let start = i;
            i += usize::from(neg);
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if let Ok(v) = line[start..i].parse::<f64>() {
                shape.push('#');
                ranges.push((v, v));
            } else {
                shape.push_str(&line[start..i]);
            }
            continue;
        }
        let ch = line[i..].chars().next().expect("valid utf8 boundary");
        shape.push(ch);
        i += ch.len_utf8();
    }
    (shape, ranges)
}

fn parse_numeric_range(inner: &str) -> Option<(f64, f64)> {
    let t = inner.trim();
    let b = t.as_bytes();
    let start = usize::from(t.starts_with('-'));
    let mut i = start;
    while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
        i += 1;
    }
    if i == start || i >= b.len() || b[i] != b'-' {
        return None;
    }
    let lo = t[..i].parse::<f64>().ok()?;
    let hi = t[i + 1..].trim().parse::<f64>().ok()?;
    Some((lo.min(hi), lo.max(hi)))
}

fn values_in_ranges(values: &[f64], ranges: &[(f64, f64)]) -> bool {
    values.len() == ranges.len()
        && values
            .iter()
            .zip(ranges)
            .all(|(&v, &(lo, hi))| v >= lo - 1e-6 && v <= hi + 1e-6)
}
