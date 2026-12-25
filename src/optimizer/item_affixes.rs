use std::ops::Range;

use crate::copilot::normalize_waystone_mod_line;
use crate::guardrails::starter_catalog::{DbBaseEntry, StarterGearCatalog};
use crate::guardrails::types::parse_raw_item_header;

use super::item_affixes_match::{line_shape, parse_unheaded};
use super::slot_priority::{AffixAction, NextUpgrade, ReplacedAffix, SlotStatPriority};

const MAX_NEXT_UPGRADES: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AffixKind {
    Prefix,
    Suffix,
    Unknown,
}

impl AffixKind {
    pub(super) fn from_is_prefix(is_prefix: bool) -> Self {
        if is_prefix {
            Self::Prefix
        } else {
            Self::Suffix
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct ItemAffix {
    pub(super) kind: AffixKind,
    pub(super) group: Option<String>,
    pub(super) fractured: bool,
    pub(super) lines: Range<usize>,
    pub(super) display: Vec<String>,
}

#[derive(Debug, Clone)]
pub(super) struct ItemAffixes {
    pub(super) locked: Option<&'static str>,
    pub(super) affixes: Vec<ItemAffix>,
    pub(super) insert_at: usize,
}

/// Picks the best single-affix change from each equipped, unlocked slot, ordered by score.
pub(super) fn next_upgrades(slots: &[SlotStatPriority]) -> Vec<NextUpgrade> {
    let mut ranked: Vec<_> = slots
        .iter()
        .enumerate()
        .filter(|(_, s)| s.equipped && s.note.is_none())
        .filter_map(|(i, s)| {
            s.affixes.first().map(|a| {
                (
                    i,
                    NextUpgrade {
                        slot: s.slot.clone(),
                        base: s.base.clone(),
                        affix: a.clone(),
                    },
                )
            })
        })
        .collect();
    ranked.sort_by(|(ai, a), (bi, b)| {
        b.affix
            .score
            .total_cmp(&a.affix.score)
            .then_with(|| ai.cmp(bi))
    });
    ranked.truncate(MAX_NEXT_UPGRADES);
    ranked.into_iter().map(|(_, u)| u).collect()
}

impl ItemAffixes {
    pub(super) fn parse(raw: &str, base: &DbBaseEntry, catalog: &StarterGearCatalog) -> Self {
        let lines: Vec<&str> = raw.lines().collect();
        let locked = if parse_raw_item_header(raw).0 == "UNIQUE" {
            Some("unique")
        } else if lines.iter().any(|l| l.trim() == "Corrupted") {
            Some("corrupted")
        } else {
            None
        };
        if locked.is_some() {
            return Self {
                locked,
                affixes: Vec::new(),
                insert_at: lines.len(),
            };
        }
        if lines
            .iter()
            .any(|l| l.trim_start().starts_with("{ ") && l.contains(" Modifier"))
        {
            return parse_advanced(&lines, base, catalog);
        }
        if let Some(i) = lines
            .iter()
            .position(|l| l.trim().starts_with("Implicits:"))
        {
            let n = lines[i]
                .trim()
                .strip_prefix("Implicits:")
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0);
            return parse_unheaded(&lines, (i + 1 + n).min(lines.len()), base, catalog, false);
        }
        let start = lines
            .iter()
            .position(|l| l.trim().starts_with("Item Level:"))
            .map_or(lines.len(), |ilvl| {
                lines[ilvl + 1..]
                    .iter()
                    .position(|l| l.trim() == "--------")
                    .map_or(ilvl + 1, |r| ilvl + r + 2)
            });
        parse_unheaded(&lines, start, base, catalog, true)
    }

    pub(super) fn open(&self, kind: AffixKind) -> u8 {
        if kind == AffixKind::Unknown {
            return 0;
        }
        let same = self.affixes.iter().filter(|a| a.kind == kind).count();
        3usize
            .saturating_sub(same)
            .min(6usize.saturating_sub(self.affixes.len())) as u8
    }

    pub(super) fn edit(
        &self,
        raw: &str,
        replace: Option<&ItemAffix>,
        new_lines: &[String],
    ) -> String {
        let mut lines: Vec<&str> = raw.lines().collect();
        let refs = new_lines.iter().map(String::as_str);
        match replace {
            Some(affix) => {
                lines.splice(affix.lines.clone(), refs);
            }
            None => {
                let pos = self.insert_at.min(lines.len());
                lines.splice(pos..pos, refs);
            }
        }
        lines.join("\n")
    }

    pub(super) fn plan_candidate(
        &self,
        raw: &str,
        group: &str,
        is_prefix: bool,
        lines: &[String],
        worth: &[f64],
        tie_tol: f64,
    ) -> Option<(AffixAction, Vec<ReplacedAffix>, String)> {
        let kind = AffixKind::from_is_prefix(is_prefix);
        if let Some((idx, existing)) = self
            .affixes
            .iter()
            .enumerate()
            .find(|(_, a)| a.group.as_deref() == Some(group))
        {
            if existing.fractured {
                return None;
            }
            let replaced = ReplacedAffix {
                lines: existing.display.clone(),
                worth: worth[idx],
            };
            return Some((
                AffixAction::Upgrade,
                vec![replaced],
                self.edit(raw, Some(existing), lines),
            ));
        }
        if self.open(kind) > 0 {
            return Some((AffixAction::Add, Vec::new(), self.edit(raw, None, lines)));
        }
        let removable: Vec<_> = self
            .affixes
            .iter()
            .enumerate()
            .filter(|(_, a)| a.kind == kind && !a.fractured)
            .collect();
        let &min_worth = removable
            .iter()
            .map(|(i, _)| &worth[*i])
            .min_by(|a, b| a.total_cmp(b))?;
        let victims: Vec<_> = removable
            .into_iter()
            .filter(|(i, _)| worth[*i] <= min_worth + tie_tol)
            .collect();
        let replaces = victims
            .iter()
            .map(|(i, a)| ReplacedAffix {
                lines: a.display.clone(),
                worth: worth[*i],
            })
            .collect();
        Some((
            AffixAction::Swap,
            replaces,
            self.edit(raw, Some(victims[0].1), lines),
        ))
    }
}

fn parse_advanced(lines: &[&str], base: &DbBaseEntry, catalog: &StarterGearCatalog) -> ItemAffixes {
    let mut mods: Vec<_> = catalog
        .mods_by_group
        .iter()
        .flat_map(|(g, tiers)| {
            tiers
                .iter()
                .filter(|m| m.spawn_weight(&base.tags) > 0)
                .map(move |m| {
                    (
                        g.as_str(),
                        m,
                        m.lines.iter().map(|l| line_shape(l)).collect::<Vec<_>>(),
                    )
                })
        })
        .collect();
    mods.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.id.cmp(&b.1.id)));
    let mut affixes = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let Some((kind, fractured, name)) = parse_advanced_header(lines[i].trim()) else {
            i += 1;
            continue;
        };
        let start = i + 1;
        let mut end = start;
        while end < lines.len()
            && !lines[end].trim().starts_with('{')
            && lines[end].trim() != "--------"
        {
            end += 1;
        }
        while end > start && lines[end - 1].trim().is_empty() {
            end -= 1;
        }
        i = end;
        if end == start {
            continue;
        }
        let block = &lines[start..end];
        let display = block
            .iter()
            .map(|l| normalize_waystone_mod_line(l).0)
            .collect();
        let shapes: Vec<_> = block.iter().map(|l| line_shape(l)).collect();
        let is_prefix = kind == AffixKind::Prefix;
        let group = name.as_deref().and_then(|n| {
            mods.iter()
                .find(|(_, m, ms)| {
                    m.is_prefix == is_prefix && m.affix.as_deref() == Some(n) && *ms == shapes
                })
                .map(|(g, _, _)| (*g).to_string())
        });
        affixes.push(ItemAffix {
            kind,
            group,
            fractured,
            lines: start..end,
            display,
        });
    }
    let insert_at = affixes.last().map_or(lines.len(), |a| a.lines.end);
    ItemAffixes {
        locked: None,
        affixes,
        insert_at,
    }
}

fn parse_advanced_header(trimmed: &str) -> Option<(AffixKind, bool, Option<String>)> {
    let (before, after) = trimmed.strip_prefix('{')?.split_once(" Modifier")?;
    let mut kind = None;
    let mut fractured = false;
    for word in before.split_whitespace() {
        match word {
            "Prefix" => kind = Some(AffixKind::Prefix),
            "Suffix" => kind = Some(AffixKind::Suffix),
            "Fractured" => fractured = true,
            _ => {}
        }
    }
    let name = after
        .split_once('"')
        .and_then(|(_, r)| r.split_once('"'))
        .map(|(n, _)| n.to_string())
        .filter(|n| !n.is_empty());
    Some((kind?, fractured, name))
}
