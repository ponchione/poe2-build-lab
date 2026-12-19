use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, GemSpec, SkillGroup};
use crate::db::IndexDb;

use super::gem_clipboard::{find_live_family_match, find_live_gem_match};
use super::gem_clipboard_parse::{GemKind, ParsedUncutGem, parse_uncut_gem_text};
use super::gem_db::{DbGemRecord, primary_active_in_group, resolve_gem_cached};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UncutGemRecommendation {
    pub priority: u8,
    pub action: String,
    pub gem_name: String,
    pub gem_id: String,
    pub attr: String,
    pub gem_tier: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_index: Option<usize>,
    pub group_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_level: Option<u32>,
    pub target_level: u32,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UncutGemClipboardReport {
    pub parsed: ParsedUncutGem,
    pub has_live_spec: bool,
    pub headline: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recommendations: Vec<UncutGemRecommendation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub already_satisfied: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub future_unlocks: Vec<String>,
}

struct UncutEvalAcc<'a> {
    parsed: &'a ParsedUncutGem,
    db: &'a IndexDb,
    live_spec: Option<&'a BuildSpec>,
    cache: HashMap<String, Option<DbGemRecord>>,
    recommendations: Vec<UncutGemRecommendation>,
    already_satisfied: Vec<String>,
    future_unlocks: Vec<String>,
}

struct GroupEntryCtx<'a> {
    group_idx: usize,
    group_label: &'a str,
    is_priority_dps: bool,
}

/// Advise which planned Active, Spirit, or Support Gems to cut or upgrade with an Uncut Gem.
pub fn evaluate_uncut_gem_clipboard(
    db: &IndexDb,
    planned_spec: &BuildSpec,
    live_spec: Option<&BuildSpec>,
    raw_text: &str,
) -> UncutGemClipboardReport {
    let parsed = parse_uncut_gem_text(raw_text);
    let has_live_spec = live_spec.is_some();
    let mut acc = UncutEvalAcc {
        parsed: &parsed,
        db,
        live_spec,
        cache: HashMap::new(),
        recommendations: Vec::new(),
        already_satisfied: Vec::new(),
        future_unlocks: Vec::new(),
    };
    let mut seen_keys = BTreeSet::new();

    for (idx, grp) in planned_spec.skills.iter().enumerate() {
        if !grp.enabled {
            continue;
        }
        let group_idx = idx + 1;
        let group_label = resolve_group_label(grp, group_idx, db, &mut acc.cache);
        let role_lower = grp.role.to_ascii_lowercase();
        let gctx = GroupEntryCtx {
            group_idx,
            group_label: &group_label,
            is_priority_dps: grp.full_dps
                || group_idx == planned_spec.character.main_socket_group as usize,
        };

        for gem in &grp.gems {
            if !gem.enabled {
                continue;
            }
            let Some(gdb) = resolve_gem_cached(gem, db, &mut acc.cache) else {
                continue;
            };
            let gem_kind = classify_planned_gem_kind(&gdb, &role_lower);
            if gem_kind != parsed.gem_kind || (gem_kind == GemKind::Support && gdb.is_lineage) {
                continue;
            }
            let dedup_key = if gem_kind == GemKind::Support {
                format!("{group_idx}:{}", gdb.canonical_id.to_ascii_lowercase())
            } else {
                gdb.canonical_id.to_ascii_lowercase()
            };
            if !seen_keys.insert(dedup_key) {
                continue;
            }
            if gdb.tier > parsed.level_or_tier {
                let unit = if gem_kind == GemKind::Support {
                    "Tier"
                } else {
                    "Lv"
                };
                acc.future_unlocks
                    .push(format!("{} ({unit} {})", gdb.name, gdb.tier));
                continue;
            }
            let live_hit = live_spec
                .and_then(|ls| find_live_gem_match(ls, &gdb.name, Some(&gdb), db, &mut acc.cache));
            if gem_kind == GemKind::Support {
                acc.record_support(&gctx, &gdb, gem, live_hit);
            } else {
                acc.record_active(&gctx, &gdb, gem, live_hit);
            }
        }
    }

    acc.recommendations.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| b.gem_tier.cmp(&a.gem_tier))
            .then_with(|| a.group_index.cmp(&b.group_index))
    });

    let kind_label = match parsed.gem_kind {
        GemKind::Skill => format!("Uncut Skill Gem Lv {}", parsed.level_or_tier),
        GemKind::Spirit => format!("Uncut Spirit Gem Lv {}", parsed.level_or_tier),
        GemKind::Support => format!("Uncut Support Gem Tier {}", parsed.level_or_tier),
    };
    let (headline, summary) = if let Some(top) = acc.recommendations.first() {
        let verb = if top.action == "upgrade_level" {
            "UPGRADE"
        } else {
            "CUT NOW"
        };
        (
            format!("{verb} — {} ({kind_label})", top.gem_name),
            format!(
                "{} ({} recommendation(s))",
                top.reason,
                acc.recommendations.len()
            ),
        )
    } else if !acc.future_unlocks.is_empty() {
        (
            format!("SAVE / STASH — {kind_label}"),
            format!(
                "All eligible gems are covered. Upcoming: {}.",
                acc.future_unlocks.join(", ")
            ),
        )
    } else {
        (
            format!("NO PENDING CUTS — {kind_label}"),
            format!(
                "All planned {} gems at this level/tier are already equipped.",
                parsed.gem_kind.as_str()
            ),
        )
    };

    let UncutEvalAcc {
        recommendations,
        already_satisfied,
        future_unlocks,
        ..
    } = acc;

    UncutGemClipboardReport {
        parsed,
        has_live_spec,
        headline,
        summary,
        recommendations,
        already_satisfied,
        future_unlocks,
    }
}

impl UncutEvalAcc<'_> {
    fn record_support(
        &mut self,
        gctx: &GroupEntryCtx<'_>,
        gdb: &DbGemRecord,
        gem: &GemSpec,
        live_hit: Option<&GemSpec>,
    ) {
        if live_hit.is_some() {
            self.already_satisfied
                .push(format!("{} ({})", gdb.name, gctx.group_label));
            return;
        }
        let fam_old = self.live_spec.and_then(|ls| {
            gdb.gem_family
                .as_deref()
                .and_then(|f| find_live_family_match(ls, f, self.db, &mut self.cache))
        });
        let (priority, action, reason) = if let Some((old_name, old_tier)) = fam_old {
            if gdb.tier > old_tier {
                (
                    2,
                    "upgrade_tier".to_string(),
                    format!(
                        "Upgrades {old_name} (T{old_tier}) -> {} (T{}) in {}",
                        gdb.name, gdb.tier, gctx.group_label
                    ),
                )
            } else {
                self.already_satisfied
                    .push(format!("{} (covered by {old_name})", gdb.name));
                return;
            }
        } else {
            let prio = if gctx.is_priority_dps { 1 } else { 2 };
            let exact = if gdb.tier == self.parsed.level_or_tier {
                "exact tier match"
            } else {
                "unlocked"
            };
            (
                prio,
                "cut_new".to_string(),
                format!(
                    "Cut Tier {} support for {} ({exact})",
                    gdb.tier, gctx.group_label
                ),
            )
        };
        self.recommendations.push(UncutGemRecommendation {
            priority,
            action,
            gem_name: gdb.name.clone(),
            gem_id: gdb.canonical_id.clone(),
            attr: gdb.attr.clone(),
            gem_tier: gdb.tier,
            group_index: Some(gctx.group_idx),
            group_label: gctx.group_label.to_string(),
            live_level: None,
            target_level: gem.level.max(1),
            reason,
        });
    }

    fn record_active(
        &mut self,
        gctx: &GroupEntryCtx<'_>,
        gdb: &DbGemRecord,
        gem: &GemSpec,
        live_hit: Option<&GemSpec>,
    ) {
        let target_lv = gem.level.max(1);
        match live_hit {
            None => {
                let prio = if gctx.is_priority_dps { 1 } else { 2 };
                let reason = if self.live_spec.is_some() {
                    format!(
                        "Missing from live.toml — cut for {} (unlocks Lv {})",
                        gctx.group_label, gdb.tier
                    )
                } else {
                    format!(
                        "Planned in {} (unlocks Lv {}, target Lv {target_lv})",
                        gctx.group_label, gdb.tier
                    )
                };
                self.recommendations.push(UncutGemRecommendation {
                    priority: prio,
                    action: "cut_new".to_string(),
                    gem_name: gdb.name.clone(),
                    gem_id: gdb.canonical_id.clone(),
                    attr: gdb.attr.clone(),
                    gem_tier: gdb.tier,
                    group_index: Some(gctx.group_idx),
                    group_label: gctx.group_label.to_string(),
                    live_level: None,
                    target_level: target_lv,
                    reason,
                });
            }
            Some(eq) => {
                let live_lv = eq.level.max(1);
                if live_lv < self.parsed.level_or_tier && live_lv < target_lv {
                    let prio = if gctx.is_priority_dps { 2 } else { 3 };
                    let next_lv = self.parsed.level_or_tier.min(target_lv);
                    self.recommendations.push(UncutGemRecommendation {
                        priority: prio,
                        action: "upgrade_level".to_string(),
                        gem_name: gdb.name.clone(),
                        gem_id: gdb.canonical_id.clone(),
                        attr: gdb.attr.clone(),
                        gem_tier: gdb.tier,
                        group_index: Some(gctx.group_idx),
                        group_label: gctx.group_label.to_string(),
                        live_level: Some(live_lv),
                        target_level: target_lv,
                        reason: format!(
                            "Upgrade equipped Lv {live_lv} -> Lv {next_lv} (target Lv {target_lv}) in {}",
                            gctx.group_label
                        ),
                    });
                } else {
                    self.already_satisfied
                        .push(format!("{} (Lv {live_lv})", gdb.name));
                }
            }
        }
    }
}

fn resolve_group_label(
    grp: &SkillGroup,
    group_idx: usize,
    db: &IndexDb,
    cache: &mut HashMap<String, Option<DbGemRecord>>,
) -> String {
    if let Some(label) = grp.label.as_deref().filter(|s| !s.trim().is_empty()) {
        return label.trim().to_string();
    }
    primary_active_in_group(grp, db, cache)
        .and_then(|a| {
            resolve_gem_cached(a, db, cache)
                .map(|d| d.name)
                .or_else(|| a.name_spec.clone())
        })
        .unwrap_or_else(|| format!("Group #{group_idx}"))
}

fn classify_planned_gem_kind(gdb: &DbGemRecord, role_lower: &str) -> GemKind {
    if gdb.is_support {
        GemKind::Support
    } else if gdb.is_spirit
        || matches!(
            role_lower,
            "aura" | "herald" | "persistent" | "spirit_buff" | "aura_reservation"
        )
    {
        GemKind::Spirit
    } else {
        GemKind::Skill
    }
}
