pub mod radar;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::{Context, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::db::{
    CoverageOverallStatus, CoverageStatusCounts, IndexDb, build_fts5_match_expr,
};
use crate::ingest::{
    clean_skilltree_stat_text, extract_overlay_unique_lines_from_raw, strip_leading_pob_tags,
};
use crate::optimizer::supports::does_type_expression_match;

/// A saved SQLite/FTS5 mechanic query executed live against `data/poe2.db` (§6.11).
#[derive(Debug, Clone, Copy)]
pub struct SavedMechanicQuery {
    pub id: &'static str,
    pub label: &'static str,
    pub fts_expr: &'static str,
    pub match_terms: &'static [&'static str],
    pub aliases: &'static [&'static str],
    pub defensive_mechanic: bool,
}

const SAVED_MECHANIC_QUERIES: &[SavedMechanicQuery] = &[
    SavedMechanicQuery {
        id: "armour-break",
        label: "Armour Break",
        fts_expr: "\"armour\" AND (\"break\" OR \"broken\" OR \"breaking\")",
        match_terms: &["break", "broken", "breaking", "armour"],
        aliases: &["armour break", "broken armour", "break armour", "armor break"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "bleed",
        label: "Bleed",
        fts_expr: "\"bleed\" OR \"bleeding\" OR \"blood loss\" OR \"incision\"",
        match_terms: &["bleed", "blood loss", "incision", "aggravat"],
        aliases: &["bleeding", "blood loss", "aggravate bleed"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "poison",
        label: "Poison",
        fts_expr: "\"poison\" OR \"poisoned\" OR \"poisoning\"",
        match_terms: &["poison"],
        aliases: &["poisoned", "poisoning"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "ignite",
        label: "Ignite",
        fts_expr: "\"ignite\" OR \"ignited\" OR \"igniting\" OR \"flammability\"",
        match_terms: &["ignit", "flammability", "burn"],
        aliases: &["ignited", "igniting", "flammability", "burn", "burning"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "freeze",
        label: "Freeze",
        fts_expr: "\"freeze\" OR \"frozen\" OR \"freezing\" OR \"shatter\" OR \"shattering\"",
        match_terms: &["freez", "frozen", "shatter"],
        aliases: &["frozen", "freezing", "shatter"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "shock",
        label: "Shock",
        fts_expr: "\"shock\" OR \"shocked\" OR \"shocking\"",
        match_terms: &["shock"],
        aliases: &["shocked", "shocking"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "electrocute",
        label: "Electrocute",
        fts_expr: "\"electrocute\" OR \"electrocuted\" OR \"electrocuting\"",
        match_terms: &["electrocut"],
        aliases: &["electrocuted", "electrocuting"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "pin",
        label: "Pin",
        fts_expr: "\"pin\" OR \"pinned\" OR \"pinning\"",
        match_terms: &["pin", "pinned", "pinning"],
        aliases: &["pinned", "pinning"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "frenzy-charge",
        label: "Frenzy Charge",
        fts_expr: "\"frenzy\" AND (\"charge\" OR \"charges\")",
        match_terms: &["frenzy charge"],
        aliases: &["frenzy", "frenzy charge", "frenzy charges"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "power-charge",
        label: "Power Charge",
        fts_expr: "\"power\" AND (\"charge\" OR \"charges\")",
        match_terms: &["power charge"],
        aliases: &["power", "power charge", "power charges"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "endurance-charge",
        label: "Endurance Charge",
        fts_expr: "\"endurance\" AND (\"charge\" OR \"charges\")",
        match_terms: &["endurance charge"],
        aliases: &["endurance", "endurance charge", "endurance charges"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "rage",
        label: "Rage",
        fts_expr: "\"rage\"",
        match_terms: &["rage"],
        aliases: &[],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "thorns",
        label: "Thorns",
        fts_expr: "\"thorns\"",
        match_terms: &["thorns", "retaliat"],
        aliases: &["retaliate"],
        defensive_mechanic: true,
    },
    SavedMechanicQuery {
        id: "curse",
        label: "Curse",
        fts_expr: "\"curse\" OR \"cursed\" OR \"curses\"",
        match_terms: &["curse"],
        aliases: &["cursed", "curses", "hex"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "wither",
        label: "Wither",
        fts_expr: "\"wither\" OR \"withered\" OR \"withering\"",
        match_terms: &["wither"],
        aliases: &["withered", "withering"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "exposure",
        label: "Exposure",
        fts_expr: "\"exposure\"",
        match_terms: &["exposure"],
        aliases: &[],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "stun",
        label: "Stun",
        fts_expr: "\"stun\" OR \"stunned\" OR \"stunning\"",
        match_terms: &["stun"],
        aliases: &["heavy stun", "stunned", "stunning"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "critical",
        label: "Critical Hit",
        fts_expr: "\"critical\"",
        match_terms: &["critical"],
        aliases: &["crit", "critical hit", "critical hits"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "remnant",
        label: "Remnant & Infusion",
        fts_expr: "\"remnant\" OR \"remnants\" OR \"infusion\"",
        match_terms: &["remnant", "infusion"],
        aliases: &["remnants", "infusion", "infusions"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "minion",
        label: "Minion & Companion",
        fts_expr: "\"minion\" OR \"minions\" OR \"companion\" OR \"companions\"",
        match_terms: &["minion", "companion", "offering"],
        aliases: &["minions", "companion", "companions"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "totem",
        label: "Totem",
        fts_expr: "\"totem\" OR \"totems\"",
        match_terms: &["totem"],
        aliases: &["totems"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "presence",
        label: "Presence",
        fts_expr: "\"presence\"",
        match_terms: &["presence"],
        aliases: &[],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "block",
        label: "Block & Parry",
        fts_expr: "\"block\" OR \"blocking\" OR \"parry\" OR \"parried\"",
        match_terms: &["block", "parr"],
        aliases: &["blocking", "parry", "parried"],
        defensive_mechanic: true,
    },
    SavedMechanicQuery {
        id: "charm",
        label: "Charm",
        fts_expr: "\"charm\" OR \"charms\"",
        match_terms: &["charm"],
        aliases: &["charms"],
        defensive_mechanic: true,
    },
    SavedMechanicQuery {
        id: "blind",
        label: "Blind",
        fts_expr: "\"blind\" OR \"blinded\" OR \"blinding\"",
        match_terms: &["blind"],
        aliases: &["blinded", "blinding"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "corpse",
        label: "Corpse",
        fts_expr: "\"corpse\" OR \"corpses\"",
        match_terms: &["corpse"],
        aliases: &["corpses"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "stealth",
        label: "Stealth & Ambush",
        fts_expr: "\"stealth\" OR \"ambush\" OR \"ambushing\"",
        match_terms: &["stealth", "ambush"],
        aliases: &["ambush", "ambushing"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "impale",
        label: "Impale",
        fts_expr: "\"impale\" OR \"impaled\" OR \"impaling\"",
        match_terms: &["impal"],
        aliases: &["impaled", "impaling"],
        defensive_mechanic: false,
    },
    SavedMechanicQuery {
        id: "weapon-set",
        label: "Weapon Set",
        fts_expr: "(\"weapon\" AND \"set\") OR (\"weapon\" AND \"swap\")",
        match_terms: &["weapon set", "weapon swap"],
        aliases: &["weapon set", "weapon swap", "swap"],
        defensive_mechanic: true,
    },
];

/// Returns all built-in saved SQLite/FTS5 mechanic queries.
pub fn saved_mechanic_queries() -> &'static [SavedMechanicQuery] {
    SAVED_MECHANIC_QUERIES
}

/// Resolves a user-provided mechanic string against the saved queries by ID, label, or alias.
pub fn resolve_saved_mechanic(term: &str) -> Option<&'static SavedMechanicQuery> {
    let needle = normalize_mechanic_key(term);
    if needle.is_empty() {
        return None;
    }
    SAVED_MECHANIC_QUERIES.iter().find(|q| {
        normalize_mechanic_key(q.id) == needle
            || normalize_mechanic_key(q.label) == needle
            || q.aliases
                .iter()
                .any(|a| normalize_mechanic_key(a) == needle)
    })
}

fn normalize_mechanic_key(s: &str) -> String {
    s.trim()
        .to_ascii_lowercase()
        .replace(['_', '-'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Options controlling `poe2lab synergy` (§6.11).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SynergyOptions {
    /// Optional mechanic term or saved query ID (e.g. `"bleed"`, `"armour-break"`, `"frenzy charge"`).
    /// When `None`, runs all saved SQLite/FTS5 queries and surfaces top cross-mechanic synergies.
    pub mechanic: Option<String>,
    /// Include entities with `partial`, `none`, or `no_lines` PoB2 coverage (default: `false`).
    pub include_unverified: bool,
    /// Maximum number of ranked enabler↔payoff pairs returned (default: `20`).
    pub limit: usize,
}

impl Default for SynergyOptions {
    fn default() -> Self {
        Self {
            mechanic: None,
            include_unverified: false,
            limit: 20,
        }
    }
}

/// Functional role of an entity with respect to a mechanic.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum SynergyRole {
    Enabler,
    Payoff,
    Both,
}

impl SynergyRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Enabler => "enabler",
            Self::Payoff => "payoff",
            Self::Both => "both",
        }
    }
}

/// Concrete entity participating in a synergy pair.
///
/// `(kind, id, scope)` is always the exact primary key in `data/poe2.db`'s `entities` table.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SynergyEntity {
    pub kind: String,
    pub id: String,
    pub scope: String,
    pub category: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class_name: Option<String>,
    pub role: SynergyRole,
    pub coverage_status: CoverageOverallStatus,
    pub coverage_counts: CoverageStatusCounts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched_lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_reasons: Vec<String>,
}

/// A paired enabler and payoff backed by shared tags and/or stat text in `data/poe2.db`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SynergyPair {
    pub rank: usize,
    pub mechanic: String,
    pub score: f64,
    pub verified: bool,
    pub enabler: SynergyEntity,
    pub payoff: SynergyEntity,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_terms: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_support_compatible: Option<bool>,
    pub rationale: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_warning: Option<String>,
}

/// Reference to an unverified entity transparently filtered out under default coverage mode.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExcludedEntityRef {
    pub kind: String,
    pub id: String,
    pub scope: String,
    pub category: String,
    pub name: String,
    pub coverage_status: CoverageOverallStatus,
    pub coverage_counts: CoverageStatusCounts,
}

/// Summary of entities excluded by the default full-coverage filter.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FilteredUnverifiedSummary {
    pub total_filtered: usize,
    pub partial_count: usize,
    pub none_count: usize,
    pub no_lines_count: usize,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by_kind: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sample_excluded: Vec<ExcludedEntityRef>,
}

/// Per-mechanic summary counts produced by saved or custom synergy queries.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MechanicBreakdown {
    pub mechanic: String,
    pub label: String,
    pub fts_expr: String,
    pub matched_entities: usize,
    pub verified_entities: usize,
    pub filtered_unverified_entities: usize,
    pub enabler_count: usize,
    pub payoff_count: usize,
    pub pairs_found: usize,
}

/// Complete structured report returned by `poe2lab synergy` (§6.11).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SynergyReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mechanic_query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_saved_query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fts_expr: Option<String>,
    pub include_unverified: bool,
    pub limit: usize,
    pub total_pairs_found: usize,
    pub total_returned: usize,
    pub verified_returned: usize,
    pub unverified_returned: usize,
    pub filtered_unverified: FilteredUnverifiedSummary,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mechanics: Vec<MechanicBreakdown>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enablers: Vec<SynergyEntity>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub payoffs: Vec<SynergyEntity>,
    pub pairs: Vec<SynergyPair>,
    pub available_saved_mechanics: Vec<String>,
}

/// Runs saved or free-form SQLite/FTS5 synergy queries over `data/poe2.db` (§6.11).
pub fn query_synergies(db: &IndexDb, opts: &SynergyOptions) -> Result<SynergyReport> {
    let available_saved_mechanics: Vec<String> = SAVED_MECHANIC_QUERIES
        .iter()
        .map(|q| q.id.to_string())
        .collect();

    // Preload coverage status counts and passive overrides once for all synergy-eligible kinds.
    let coverage_map = preload_coverage_counts(db)?;
    let passive_overrides = preload_passive_overrides(db)?;

    if let Some(raw_term) = opts.mechanic.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let (mechanic_id, label, fts_expr, match_terms, defensive_mechanic, saved_id) =
            if let Some(saved) = resolve_saved_mechanic(raw_term) {
                (
                    saved.id.to_string(),
                    saved.label.to_string(),
                    saved.fts_expr.to_string(),
                    saved
                        .match_terms
                        .iter()
                        .map(|s| (*s).to_string())
                        .collect::<Vec<_>>(),
                    saved.defensive_mechanic,
                    Some(saved.id.to_string()),
                )
            } else {
                let expr = build_fts5_match_expr(raw_term)?;
                let terms = extract_custom_match_terms(raw_term);
                let is_def = terms.iter().any(|t| {
                    matches!(
                        t.as_str(),
                        "block" | "parry" | "charm" | "armour" | "evasion" | "threshold" | "defence"
                    )
                });
                (
                    normalize_mechanic_key(raw_term).replace(' ', "-"),
                    raw_term.to_string(),
                    expr,
                    terms,
                    is_def,
                    None,
                )
            };

        let eval = evaluate_single_mechanic(
            db,
            &coverage_map,
            &passive_overrides,
            &mechanic_id,
            &label,
            &fts_expr,
            &match_terms,
            defensive_mechanic,
            opts.include_unverified,
        )?;

        let total_pairs_found = eval.pairs.len();
        let mut pairs = select_diverse_pairs(eval.pairs, opts.limit, 3);
        for (idx, p) in pairs.iter_mut().enumerate() {
            p.rank = idx + 1;
        }
        let verified_returned = pairs.iter().filter(|p| p.verified).count();
        let unverified_returned = pairs.len() - verified_returned;

        let enablers = eval
            .enablers
            .into_iter()
            .take(opts.limit.max(10))
            .collect();
        let payoffs = eval
            .payoffs
            .into_iter()
            .take(opts.limit.max(10))
            .collect();

        Ok(SynergyReport {
            mechanic_query: Some(raw_term.to_string()),
            resolved_saved_query: saved_id,
            fts_expr: Some(fts_expr),
            include_unverified: opts.include_unverified,
            limit: opts.limit,
            total_pairs_found,
            total_returned: pairs.len(),
            verified_returned,
            unverified_returned,
            filtered_unverified: eval.filtered_unverified,
            mechanics: vec![eval.breakdown],
            enablers,
            payoffs,
            pairs,
            available_saved_mechanics,
        })
    } else {
        // Multi-mechanic discovery mode: run every saved SQLite/FTS5 query and surface diverse top pairs.
        let mut mechanics = Vec::with_capacity(SAVED_MECHANIC_QUERIES.len());
        let mut all_pairs: Vec<SynergyPair> = Vec::new();
        let mut excluded_seen: BTreeMap<(String, String, String), ExcludedEntityRef> =
            BTreeMap::new();

        for saved in SAVED_MECHANIC_QUERIES {
            let terms: Vec<String> = saved.match_terms.iter().map(|s| (*s).to_string()).collect();
            let eval = evaluate_single_mechanic(
                db,
                &coverage_map,
                &passive_overrides,
                saved.id,
                saved.label,
                saved.fts_expr,
                &terms,
                saved.defensive_mechanic,
                opts.include_unverified,
            )?;
            for ex in eval.all_excluded {
                excluded_seen
                    .entry((ex.kind.clone(), ex.id.clone(), ex.scope.clone()))
                    .or_insert(ex);
            }
            mechanics.push(eval.breakdown);
            // Keep top few pairs per mechanic so cross-mechanic aggregation stays balanced and fast.
            let per_mech_cap = (opts.limit.max(10) / 3).clamp(3, 8);
            all_pairs.extend(select_diverse_pairs(eval.pairs, per_mech_cap, 2));
        }

        // Deduplicate identical entity pairs discovered by overlapping mechanics (keeping higher score).
        all_pairs.sort_by(compare_pairs);
        let mut seen_pair_entities: BTreeSet<(String, String, String, String, String, String)> =
            BTreeSet::new();
        let mut deduped_pairs = Vec::new();
        for pair in all_pairs {
            let key = (
                pair.enabler.kind.clone(),
                pair.enabler.id.clone(),
                pair.enabler.scope.clone(),
                pair.payoff.kind.clone(),
                pair.payoff.id.clone(),
                pair.payoff.scope.clone(),
            );
            if seen_pair_entities.insert(key) {
                deduped_pairs.push(pair);
            }
        }

        let total_pairs_found = deduped_pairs.len();
        let mut pairs = select_cross_mechanic_pairs(deduped_pairs, opts.limit);
        for (idx, p) in pairs.iter_mut().enumerate() {
            p.rank = idx + 1;
        }

        mechanics.sort_by(|a, b| {
            b.pairs_found
                .cmp(&a.pairs_found)
                .then_with(|| b.verified_entities.cmp(&a.verified_entities))
                .then_with(|| a.mechanic.cmp(&b.mechanic))
        });

        let filtered_unverified = summarize_excluded(excluded_seen.into_values().collect());
        let verified_returned = pairs.iter().filter(|p| p.verified).count();
        let unverified_returned = pairs.len() - verified_returned;

        Ok(SynergyReport {
            mechanic_query: None,
            resolved_saved_query: None,
            fts_expr: None,
            include_unverified: opts.include_unverified,
            limit: opts.limit,
            total_pairs_found,
            total_returned: pairs.len(),
            verified_returned,
            unverified_returned,
            filtered_unverified,
            mechanics,
            enablers: Vec::new(),
            payoffs: Vec::new(),
            pairs,
            available_saved_mechanics,
        })
    }
}

// ---------------------------------------------------------------------------
// Internal DB loading, classification, and pairing
// ---------------------------------------------------------------------------

type EntityKey = (String, String, String);

struct MechanicEvaluation {
    breakdown: MechanicBreakdown,
    filtered_unverified: FilteredUnverifiedSummary,
    all_excluded: Vec<ExcludedEntityRef>,
    enablers: Vec<SynergyEntity>,
    payoffs: Vec<SynergyEntity>,
    pairs: Vec<SynergyPair>,
}

/// Equipment slot category used to reject mutually exclusive unique pairs (H9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UniqueEquipSlot {
    Amulet,
    Belt,
    BodyArmour,
    Boots,
    Gloves,
    Helmet,
    Shield,
    Focus,
    Quiver,
    LifeFlask,
    ManaFlask,
    Spear,
    Wand,
    OneHandMace,
    Sceptre,
    Bow,
    Crossbow,
    Staff,
    Talisman,
    TwoHandMace,
}

impl UniqueEquipSlot {
    fn is_two_handed(self) -> bool {
        matches!(
            self,
            Self::Bow | Self::Crossbow | Self::Staff | Self::Talisman | Self::TwoHandMace
        )
    }

    fn is_weapon(self) -> bool {
        matches!(
            self,
            Self::Spear
                | Self::Wand
                | Self::OneHandMace
                | Self::Sceptre
                | Self::Bow
                | Self::Crossbow
                | Self::Staff
                | Self::Talisman
                | Self::TwoHandMace
        )
    }

    fn is_off_hand(self) -> bool {
        matches!(self, Self::Shield | Self::Focus | Self::Quiver)
    }
}

struct CandidateRecord {
    entity: SynergyEntity,
    enabler_score: f64,
    payoff_score: f64,
    all_lines: Vec<String>,
    unique_slot: Option<UniqueEquipSlot>,
    gem_family: Option<String>,
    skill_types: BTreeSet<String>,
    require_skill_types: Vec<String>,
    exclude_skill_types: Vec<String>,
    significant_tags: BTreeSet<String>,
    domain_terms: BTreeSet<String>,
}

/// Preloaded mapping from override scope (e.g. `"Shadow"`, `"Witch3b"`) to overridden passive node IDs.
type PassiveOverrideMap = HashMap<String, HashSet<String>>;

fn preload_passive_overrides(db: &IndexDb) -> Result<PassiveOverrideMap> {
    let mut stmt = db.connection().prepare(
        "SELECT id, scope FROM entities WHERE kind = 'passive' AND scope != ''",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut map: PassiveOverrideMap = HashMap::new();
    for row in rows {
        let (id, scope) = row?;
        map.entry(scope).or_default().insert(id);
    }
    Ok(map)
}

fn preload_coverage_counts(db: &IndexDb) -> Result<HashMap<EntityKey, CoverageStatusCounts>> {
    let mut stmt = db.connection().prepare(
        "SELECT kind, id, scope, status, COUNT(*) \
         FROM coverage \
         WHERE kind IN ('gem', 'support', 'unique', 'passive') \
         GROUP BY kind, id, scope, status",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)? as usize,
        ))
    })?;
    let mut map: HashMap<EntityKey, CoverageStatusCounts> = HashMap::new();
    for row in rows {
        let (kind, id, scope, status, count) = row?;
        let entry = map.entry((kind, id, scope)).or_default();
        match status.as_str() {
            "full" => entry.full += count,
            "partial" => entry.partial += count,
            "none" => entry.none += count,
            _ => {}
        }
    }
    Ok(map)
}

fn coverage_status_from_counts(counts: &CoverageStatusCounts) -> CoverageOverallStatus {
    if counts.total() == 0 {
        CoverageOverallStatus::NoLines
    } else if counts.partial == 0 && counts.none == 0 {
        CoverageOverallStatus::Full
    } else if counts.full == 0 && counts.partial == 0 {
        CoverageOverallStatus::None
    } else {
        CoverageOverallStatus::Partial
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_single_mechanic(
    db: &IndexDb,
    coverage_map: &HashMap<EntityKey, CoverageStatusCounts>,
    passive_overrides: &PassiveOverrideMap,
    mechanic_id: &str,
    label: &str,
    fts_expr: &str,
    match_terms: &[String],
    defensive_mechanic: bool,
    include_unverified: bool,
) -> Result<MechanicEvaluation> {
    let mut stmt = db.connection().prepare(
        "SELECT e.kind, e.id, e.name, e.scope, e.json \
         FROM search_fts AS f \
         JOIN entities AS e \
           ON e.kind = f.kind AND e.id = f.id AND e.scope = f.scope \
         WHERE search_fts MATCH ?1 \
           AND ( \
             e.kind IN ('gem', 'support', 'unique') \
             OR ( \
               e.kind = 'passive' \
               AND ( \
                 json_extract(e.json, '$.isKeystone') = 1 \
                 OR json_extract(e.json, '$.isNotable') = 1 \
                 OR ( \
                   json_extract(e.json, '$.ascendancyId') IS NOT NULL \
                   AND COALESCE(json_extract(e.json, '$.isAscendancyStart'), 0) = 0 \
                   AND COALESCE(json_extract(e.json, '$.isJewelSocket'), 0) = 0 \
                 ) \
               ) \
             ) \
           ) \
         ORDER BY e.kind ASC, CASE WHEN e.scope = '' THEN 0 ELSE 1 END ASC, e.id ASC, e.scope ASC",
    )?;

    let raw_rows: Vec<(String, String, String, String, String)> = stmt
        .query_map(params![fts_expr], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    // Track base passive `(name, stats)` so class/ascendancy override rows that are identical to
    // their base passive (e.g. `Exposed Wounds` copied verbatim into Duelist/Mercenary) are not
    // emitted redundantly, while distinct overrides (`From the Shadows`, `Rupture the Flesh`) stay.
    let mut base_passive_signatures: HashMap<String, (String, Vec<String>)> = HashMap::new();
    let mut parsed_rows: Vec<(String, String, String, String, JsonValue, Vec<String>)> =
        Vec::with_capacity(raw_rows.len());

    for (kind, id, name, scope, json_str) in raw_rows {
        let json_val: JsonValue = serde_json::from_str(&json_str)
            .with_context(|| format!("invalid JSON payload for {kind}:{id}:{scope}"))?;
        let stats = extract_entity_text_lines(&kind, &name, &json_val);
        if kind == "passive" && scope.is_empty() {
            base_passive_signatures.insert(id.clone(), (name.clone(), stats.clone()));
        }
        parsed_rows.push((kind, id, name, scope, json_val, stats));
    }

    let mut matched_entities = 0usize;
    let mut verified_entities = 0usize;
    let mut excluded_all: Vec<ExcludedEntityRef> = Vec::new();
    let mut candidates: Vec<CandidateRecord> = Vec::new();

    for (kind, id, name, scope, json_val, all_lines) in parsed_rows {
        if kind == "passive"
            && !scope.is_empty()
            && let Some((base_name, base_stats)) = base_passive_signatures.get(&id)
            && *base_name == name
            && *base_stats == all_lines
        {
            continue;
        }

        let category = classify_entity_category(&kind, &json_val);
        let cov_counts = coverage_map
            .get(&(kind.clone(), id.clone(), scope.clone()))
            .cloned()
            .unwrap_or_default();
        let cov_status = coverage_status_from_counts(&cov_counts);

        matched_entities += 1;
        if cov_status == CoverageOverallStatus::Full {
            verified_entities += 1;
        }

        if !include_unverified && cov_status != CoverageOverallStatus::Full {
            excluded_all.push(ExcludedEntityRef {
                kind,
                id,
                scope,
                category: category.to_string(),
                name,
                coverage_status: cov_status,
                coverage_counts: cov_counts,
            });
            continue;
        }

        let tags = extract_entity_tags(&kind, &scope, &json_val);
        let Some(classified) = classify_candidate_role(RoleClassifierInput {
            kind: &kind,
            category,
            mechanic_id,
            name: &name,
            tags: &tags,
            all_lines: &all_lines,
            match_terms,
            defensive_mechanic,
        }) else {
            continue;
        };

        let obj = json_val.as_object();
        let ascendancy_id = obj
            .and_then(|o| json_str(o, "ascendancyId"))
            .map(ToString::to_string);
        let ascendancy_name = obj
            .and_then(|o| json_str(o, "ascendancy_name"))
            .map(ToString::to_string);
        let class_name = obj
            .and_then(|o| json_str(o, "ascendancy_class").or_else(|| json_str(o, "scope_class")))
            .map(ToString::to_string)
            .or_else(|| {
                if kind == "passive" && !scope.is_empty() && ascendancy_id.is_none() {
                    Some(scope.clone())
                } else {
                    None
                }
            });

        let unique_slot = if kind == "unique" {
            obj.and_then(derive_unique_slot)
        } else {
            None
        };
        let gem_family = if kind == "support" {
            obj.and_then(|o| json_str(o, "gem_family"))
                .map(ToString::to_string)
        } else {
            None
        };

        let skill_types: BTreeSet<String> = obj
            .map(|o| json_str_vec(o, "skill_types").into_iter().collect())
            .unwrap_or_default();
        let require_skill_types = obj
            .map(|o| json_str_vec(o, "require_skill_types"))
            .unwrap_or_default();
        let exclude_skill_types = obj
            .map(|o| json_str_vec(o, "exclude_skill_types"))
            .unwrap_or_default();

        let significant_tags = collect_significant_tags(&tags, &skill_types);
        let domain_terms = collect_domain_terms(&name, &all_lines, &tags);

        let entity = SynergyEntity {
            kind,
            id,
            scope,
            category: category.to_string(),
            name,
            ascendancy_id,
            ascendancy_name,
            class_name,
            role: classified.role,
            coverage_status: cov_status,
            coverage_counts: cov_counts,
            tags,
            matched_lines: classified.matched_lines,
            role_reasons: classified.role_reasons,
        };

        candidates.push(CandidateRecord {
            entity,
            enabler_score: classified.enabler_score,
            payoff_score: classified.payoff_score,
            all_lines,
            unique_slot,
            gem_family,
            skill_types,
            require_skill_types,
            exclude_skill_types,
            significant_tags,
            domain_terms,
        });
    }

    // Separate enablers and payoffs for pairing + standalone inspection.
    let mut enabler_indices: Vec<usize> = Vec::new();
    let mut payoff_indices: Vec<usize> = Vec::new();
    for (idx, c) in candidates.iter().enumerate() {
        match c.entity.role {
            SynergyRole::Enabler => enabler_indices.push(idx),
            SynergyRole::Payoff => payoff_indices.push(idx),
            SynergyRole::Both => {
                enabler_indices.push(idx);
                payoff_indices.push(idx);
            }
        }
    }

    enabler_indices.sort_by(|&a, &b| compare_side_candidates(&candidates[a], &candidates[b], true));
    payoff_indices.sort_by(|&a, &b| compare_side_candidates(&candidates[a], &candidates[b], false));

    // Cap per-side candidate pool before Cartesian pairing (deduplicating tiered `gem_family`
    // supports and keeping verified candidates prioritized) so queries stay fast and clean (H9).
    const MAX_SIDE_CANDIDATES: usize = 60;
    const MAX_UNVERIFIED_SIDE: usize = 30;
    let paired_enablers = select_side_candidates(
        &candidates,
        &enabler_indices,
        MAX_SIDE_CANDIDATES,
        if include_unverified { MAX_UNVERIFIED_SIDE } else { 0 },
    );
    let paired_payoffs = select_side_candidates(
        &candidates,
        &payoff_indices,
        MAX_SIDE_CANDIDATES,
        if include_unverified { MAX_UNVERIFIED_SIDE } else { 0 },
    );

    let mut raw_pairs: Vec<RankedPairCandidate> = Vec::new();
    let mut seen_unordered: HashMap<(EntityKey, EntityKey), usize> = HashMap::new();

    for &ei in &paired_enablers {
        let en = &candidates[ei];
        for &pi in &paired_payoffs {
            if ei == pi {
                continue;
            }
            let py = &candidates[pi];
            if en.entity.kind == py.entity.kind
                && en.entity.id == py.entity.id
                && en.entity.scope == py.entity.scope
            {
                continue;
            }
            // Avoid pairing two minor non-notable ascendancy travel nodes together.
            if en.entity.category == "ascendancy_passive"
                && py.entity.category == "ascendancy_passive"
            {
                continue;
            }
            // Avoid pairing two supports with each other if neither is an active skill/unique/passive.
            if en.entity.kind == "support" && py.entity.kind == "support" {
                continue;
            }
            if entities_conflict(en, py, passive_overrides) {
                continue;
            }

            let Some(pair) = build_synergy_pair(mechanic_id, match_terms, en, py) else {
                continue;
            };

            let ek = (
                en.entity.kind.clone(),
                en.entity.id.clone(),
                en.entity.scope.clone(),
            );
            let pk = (
                py.entity.kind.clone(),
                py.entity.id.clone(),
                py.entity.scope.clone(),
            );
            let unordered = if ek <= pk { (ek, pk) } else { (pk, ek) };
            let en_dedup = entity_dedup_key(en);
            let py_dedup = entity_dedup_key(py);

            if let Some(&existing_idx) = seen_unordered.get(&unordered) {
                if compare_pairs(&pair, &raw_pairs[existing_idx].pair).is_lt() {
                    raw_pairs[existing_idx] = RankedPairCandidate {
                        pair,
                        en_dedup,
                        py_dedup,
                    };
                }
            } else {
                let idx = raw_pairs.len();
                seen_unordered.insert(unordered, idx);
                raw_pairs.push(RankedPairCandidate {
                    pair,
                    en_dedup,
                    py_dedup,
                });
            }
        }
    }

    raw_pairs.sort_by(|a, b| compare_pairs(&a.pair, &b.pair));

    // Deduplicate identical `(enabler, payoff)` names AND tiered `gem_family` supports
    // (e.g. `Barbs I/II/III`, `Concoct I/II`, `Armour Demolisher I/II`), keeping the highest-ranked
    // representative (H9).
    let mut seen_named_pairs: BTreeSet<(EntityDedupKey, EntityDedupKey)> = BTreeSet::new();
    let mut pairs = Vec::with_capacity(raw_pairs.len());
    for entry in raw_pairs {
        if seen_named_pairs.insert((entry.en_dedup, entry.py_dedup)) {
            pairs.push(entry.pair);
        }
    }

    let enablers: Vec<SynergyEntity> = enabler_indices
        .iter()
        .map(|&i| candidates[i].entity.clone())
        .collect();
    let payoffs: Vec<SynergyEntity> = payoff_indices
        .iter()
        .map(|&i| candidates[i].entity.clone())
        .collect();

    let breakdown = MechanicBreakdown {
        mechanic: mechanic_id.to_string(),
        label: label.to_string(),
        fts_expr: fts_expr.to_string(),
        matched_entities,
        verified_entities,
        filtered_unverified_entities: excluded_all.len(),
        enabler_count: enablers.len(),
        payoff_count: payoffs.len(),
        pairs_found: pairs.len(),
    };

    let filtered_unverified = summarize_excluded(excluded_all.clone());

    Ok(MechanicEvaluation {
        breakdown,
        filtered_unverified,
        all_excluded: excluded_all,
        enablers,
        payoffs,
        pairs,
    })
}

fn compare_side_candidates(
    a: &CandidateRecord,
    b: &CandidateRecord,
    is_enabler: bool,
) -> std::cmp::Ordering {
    let a_full = a.entity.coverage_status == CoverageOverallStatus::Full;
    let b_full = b.entity.coverage_status == CoverageOverallStatus::Full;
    let a_score = if is_enabler { a.enabler_score } else { a.payoff_score };
    let b_score = if is_enabler { b.enabler_score } else { b.payoff_score };
    b_full
        .cmp(&a_full)
        .then_with(|| b_score.total_cmp(&a_score))
        .then_with(|| category_rank(&a.entity.category).cmp(&category_rank(&b.entity.category)))
        .then_with(|| a.entity.name.cmp(&b.entity.name))
        .then_with(|| a.entity.id.cmp(&b.entity.id))
}

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
struct EntityDedupKey(String, String, String);

struct RankedPairCandidate {
    pair: SynergyPair,
    en_dedup: EntityDedupKey,
    py_dedup: EntityDedupKey,
}

fn select_side_candidates(
    candidates: &[CandidateRecord],
    sorted_indices: &[usize],
    max_verified: usize,
    max_unverified: usize,
) -> Vec<usize> {
    let mut out = Vec::new();
    let mut seen_dedup: BTreeSet<EntityDedupKey> = BTreeSet::new();
    let mut verified_taken = 0usize;
    let mut unverified_taken = 0usize;

    for &idx in sorted_indices {
        let c = &candidates[idx];
        let is_full = c.entity.coverage_status == CoverageOverallStatus::Full;
        if is_full && verified_taken >= max_verified {
            continue;
        }
        if !is_full && unverified_taken >= max_unverified {
            continue;
        }
        if !seen_dedup.insert(entity_dedup_key(c)) {
            continue;
        }
        out.push(idx);
        if is_full {
            verified_taken += 1;
        } else {
            unverified_taken += 1;
        }
    }
    out
}

fn entity_dedup_key(c: &CandidateRecord) -> EntityDedupKey {
    if c.entity.kind == "support"
        && let Some(ref fam) = c.gem_family
        && !fam.is_empty()
    {
        return EntityDedupKey(
            c.entity.kind.clone(),
            fam.to_ascii_lowercase(),
            strip_roman_tier(&c.entity.name).to_ascii_lowercase(),
        );
    }
    EntityDedupKey(
        c.entity.kind.clone(),
        String::new(),
        c.entity.name.to_ascii_lowercase(),
    )
}

fn strip_roman_tier(name: &str) -> &str {
    let trimmed = name.trim();
    for suffix in [" I", " II", " III", " IV", " V"] {
        if let Some(stem) = trimmed.strip_suffix(suffix) {
            return stem;
        }
    }
    trimmed
}

fn entities_conflict(
    en: &CandidateRecord,
    py: &CandidateRecord,
    passive_overrides: &PassiveOverrideMap,
) -> bool {
    if en.entity.kind == "passive" && py.entity.kind == "passive" && en.entity.id == py.entity.id {
        return true;
    }

    if let (Some(c1), Some(c2)) = (en.entity.class_name.as_deref(), py.entity.class_name.as_deref())
        && !c1.eq_ignore_ascii_case(c2)
    {
        return true;
    }

    if let (Some(a1), Some(a2)) = (
        en.entity.ascendancy_id.as_deref(),
        py.entity.ascendancy_id.as_deref(),
    ) && !a1.eq_ignore_ascii_case(a2)
    {
        // Witch3b (Abyssal Lich) shares non-overridden Witch3 (Lich) nodes, while overriding 13.
        let witch3b_overrides = passive_overrides.get("Witch3b");
        let shared_witch3 = (a1 == "Witch3"
            && a2 == "Witch3b"
            && witch3b_overrides.is_none_or(|ov| !ov.contains(&en.entity.id)))
            || (a1 == "Witch3b"
                && a2 == "Witch3"
                && witch3b_overrides.is_none_or(|ov| !ov.contains(&py.entity.id)));
        if !shared_witch3 {
            return true;
        }
    }

    // If one side constrains character class (via class override or ascendancy), reject the base
    // un-overridden passive row for any node overridden for that class or Witch3b.
    if is_base_passive_overridden_by(en, py, passive_overrides)
        || is_base_passive_overridden_by(py, en, passive_overrides)
    {
        return true;
    }

    if en.entity.kind == "unique"
        && py.entity.kind == "unique"
        && let (Some(sa), Some(sb)) = (en.unique_slot, py.unique_slot)
        && unique_slots_conflict(sa, sb)
    {
        return true;
    }

    false
}

fn is_base_passive_overridden_by(
    constrained: &CandidateRecord,
    other: &CandidateRecord,
    passive_overrides: &PassiveOverrideMap,
) -> bool {
    if other.entity.kind != "passive" || !other.entity.scope.is_empty() {
        return false;
    }
    if let Some(cls) = constrained.entity.class_name.as_deref()
        && passive_overrides
            .get(cls)
            .is_some_and(|ov| ov.contains(&other.entity.id))
    {
        return true;
    }
    if let Some(asc) = constrained.entity.ascendancy_id.as_deref()
        && passive_overrides
            .get(asc)
            .is_some_and(|ov| ov.contains(&other.entity.id))
    {
        return true;
    }
    false
}

fn derive_unique_slot(obj: &serde_json::Map<String, JsonValue>) -> Option<UniqueEquipSlot> {
    let item_type = json_str(obj, "item_type").map(str::to_ascii_lowercase);
    let category = json_str(obj, "category").map(str::to_ascii_lowercase);
    let base_name = json_str(obj, "base_name").map(str::to_ascii_lowercase);

    let key = item_type.as_deref().or(category.as_deref())?;
    match key {
        "amulet" => Some(UniqueEquipSlot::Amulet),
        "belt" => Some(UniqueEquipSlot::Belt),
        "body armour" | "body" => Some(UniqueEquipSlot::BodyArmour),
        "boots" => Some(UniqueEquipSlot::Boots),
        "gloves" => Some(UniqueEquipSlot::Gloves),
        "helmet" => Some(UniqueEquipSlot::Helmet),
        "shield" => Some(UniqueEquipSlot::Shield),
        "focus" => Some(UniqueEquipSlot::Focus),
        "quiver" => Some(UniqueEquipSlot::Quiver),
        "flask" => match base_name.as_deref() {
            Some(b) if b.contains("life flask") => Some(UniqueEquipSlot::LifeFlask),
            Some(b) if b.contains("mana flask") => Some(UniqueEquipSlot::ManaFlask),
            _ => None,
        },
        "spear" => Some(UniqueEquipSlot::Spear),
        "wand" => Some(UniqueEquipSlot::Wand),
        "one hand mace" => Some(UniqueEquipSlot::OneHandMace),
        "sceptre" => Some(UniqueEquipSlot::Sceptre),
        "bow" => Some(UniqueEquipSlot::Bow),
        "crossbow" => Some(UniqueEquipSlot::Crossbow),
        "staff" => Some(UniqueEquipSlot::Staff),
        "talisman" => Some(UniqueEquipSlot::Talisman),
        "two hand mace" => Some(UniqueEquipSlot::TwoHandMace),
        _ => None,
    }
}

fn unique_slots_conflict(a: UniqueEquipSlot, b: UniqueEquipSlot) -> bool {
    if a == b {
        // Multi-slot / dual-wieldable slots (OneHandMace, Sceptre) are allowed; Ring/Charm/Jewel
        // return None from derive_unique_slot.
        return !matches!(a, UniqueEquipSlot::OneHandMace | UniqueEquipSlot::Sceptre);
    }
    if a.is_off_hand() && b.is_off_hand() {
        return true;
    }
    if a.is_two_handed() && b.is_two_handed() {
        return true;
    }
    // Quivers can only pair with Bows.
    if (a == UniqueEquipSlot::Quiver && b.is_weapon() && b != UniqueEquipSlot::Bow)
        || (b == UniqueEquipSlot::Quiver && a.is_weapon() && a != UniqueEquipSlot::Bow)
    {
        return true;
    }
    false
}

fn build_synergy_pair(
    mechanic_id: &str,
    match_terms: &[String],
    en: &CandidateRecord,
    py: &CandidateRecord,
) -> Option<SynergyPair> {
    let mut direct_support_compatible = check_gem_support_compatibility(en, py);
    let mut blocked_direct_support = false;
    if direct_support_compatible == Some(true) {
        let sup = if en.entity.kind == "support" { en } else { py };
        if support_blocks_mechanic(&sup.all_lines, mechanic_id, match_terms) {
            direct_support_compatible = Some(false);
            blocked_direct_support = true;
        }
    }

    // Compute shared meaningful tags and domain stat terms.
    let shared_tags: Vec<String> = en
        .significant_tags
        .intersection(&py.significant_tags)
        .cloned()
        .collect();
    let shared_terms: Vec<String> = en
        .domain_terms
        .intersection(&py.domain_terms)
        .cloned()
        .collect();

    // Base role strength.
    let mut score = en.enabler_score + py.payoff_score;

    // Strongly reward cross-category synergies (e.g. gem <-> unique, gem <-> keystone,
    // gem <-> ascendancy, gem <-> support, unique <-> keystone/notable).
    score += cross_category_bonus(&en.entity.category, &py.entity.category);

    // Reward concrete tag and domain-term overlap.
    score += (shared_tags.len().min(5) as f64) * 1.4;
    score += (shared_terms.len().min(6) as f64) * 0.85;

    // Reward direct gem-support compatibility; modestly penalize incompatible or anti-synergy
    // gem-support pairs so supports that forbid the mechanic must link to a separate skill.
    match direct_support_compatible {
        Some(true) => score += 3.0,
        Some(false) => {
            if blocked_direct_support {
                score -= 2.5;
            } else if en.enabler_score >= 3.0 && py.payoff_score >= 3.0 {
                score -= 1.0;
            } else {
                score -= 3.5;
            }
        }
        None => {}
    }

    // De-emphasize small ascendancy travel nodes relative to build-defining nodes/items/gems.
    if en.entity.category == "ascendancy_passive" {
        score -= 2.5;
    }
    if py.entity.category == "ascendancy_passive" {
        score -= 2.5;
    }

    if score <= 0.5 {
        return None;
    }

    // Reward full coverage and discount unverified pairs so verified-first ranking holds cleanly
    // under `--include-unverified` (H9).
    let verified = en.entity.coverage_status == CoverageOverallStatus::Full
        && py.entity.coverage_status == CoverageOverallStatus::Full;
    if verified {
        score += 4.0;
    } else {
        score *= 0.55;
    }

    let rounded_score = (score * 100.0).round() / 100.0;

    let mut rationale_parts: Vec<String> = Vec::new();
    rationale_parts.push(format!(
        "{} [{}] enables {} -> {} [{}] pays it off",
        en.entity.name, en.entity.category, mechanic_id, py.entity.name, py.entity.category
    ));
    if let Some(true) = direct_support_compatible {
        rationale_parts.push("direct support-gem compatible".to_string());
    } else if blocked_direct_support {
        rationale_parts.push(
            "cross-skill combo (support blocks mechanic on directly supported skill)".to_string(),
        );
    } else if let Some(false) = direct_support_compatible {
        rationale_parts.push("cross-skill combo (support links to a separate skill)".to_string());
    }
    if !shared_tags.is_empty() {
        rationale_parts.push(format!(
            "shared tags: {}",
            shared_tags.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    if !shared_terms.is_empty() {
        rationale_parts.push(format!(
            "shared mechanics: {}",
            shared_terms.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
        ));
    }

    let coverage_warning = if verified {
        None
    } else {
        let mut sides = Vec::new();
        if en.entity.coverage_status != CoverageOverallStatus::Full {
            sides.push(format!(
                "enabler '{}' ({}, f={}/p={}/n={})",
                en.entity.name,
                en.entity.coverage_status.as_str(),
                en.entity.coverage_counts.full,
                en.entity.coverage_counts.partial,
                en.entity.coverage_counts.none
            ));
        }
        if py.entity.coverage_status != CoverageOverallStatus::Full {
            sides.push(format!(
                "payoff '{}' ({}, f={}/p={}/n={})",
                py.entity.name,
                py.entity.coverage_status.as_str(),
                py.entity.coverage_counts.full,
                py.entity.coverage_counts.partial,
                py.entity.coverage_counts.none
            ));
        }
        Some(format!("unverified PoB2 coverage on {}", sides.join(" and ")))
    };

    Some(SynergyPair {
        rank: 0,
        mechanic: mechanic_id.to_string(),
        score: rounded_score,
        verified,
        enabler: en.entity.clone(),
        payoff: py.entity.clone(),
        shared_tags,
        shared_terms,
        direct_support_compatible,
        rationale: rationale_parts.join("; "),
        coverage_warning,
    })
}

fn check_gem_support_compatibility(en: &CandidateRecord, py: &CandidateRecord) -> Option<bool> {
    let (gem, sup) = match (en.entity.kind.as_str(), py.entity.kind.as_str()) {
        ("gem", "support") => (en, py),
        ("support", "gem") => (py, en),
        _ => return None,
    };
    if gem.skill_types.is_empty() {
        return None;
    }
    if !sup.exclude_skill_types.is_empty()
        && does_type_expression_match(&sup.exclude_skill_types, &gem.skill_types, None)
    {
        return Some(false);
    }
    if sup.require_skill_types.is_empty() {
        return Some(true);
    }
    Some(does_type_expression_match(
        &sup.require_skill_types,
        &gem.skill_types,
        None,
    ))
}

fn cross_category_bonus(a: &str, b: &str) -> f64 {
    let pair = if a <= b { (a, b) } else { (b, a) };
    match pair {
        ("gem", "unique") | ("gem", "keystone") | ("ascendancy_notable", "gem") | ("ascendancy_option", "gem") => 4.2,
        ("gem", "gem") | ("gem", "support") | ("gem", "notable") => 3.5,
        ("keystone", "unique") | ("ascendancy_notable", "unique") | ("ascendancy_option", "unique") | ("support", "unique") => 3.4,
        ("ascendancy_notable", "keystone") | ("ascendancy_notable", "support") | ("keystone", "support") => 3.1,
        ("notable", "unique") | ("notable", "support") | ("keystone", "notable") => 2.4,
        ("ascendancy_notable", "notable") | ("ascendancy_option", "notable") => 2.2,
        ("unique", "unique") => 2.0,
        ("notable", "notable") => 0.8,
        _ if a != b => 1.8,
        _ => 0.5,
    }
}

fn compare_pairs(a: &SynergyPair, b: &SynergyPair) -> std::cmp::Ordering {
    b.verified
        .cmp(&a.verified)
        .then_with(|| b.score.total_cmp(&a.score))
        .then_with(|| a.mechanic.cmp(&b.mechanic))
        .then_with(|| a.enabler.kind.cmp(&b.enabler.kind))
        .then_with(|| a.enabler.id.cmp(&b.enabler.id))
        .then_with(|| a.enabler.scope.cmp(&b.enabler.scope))
        .then_with(|| a.payoff.kind.cmp(&b.payoff.kind))
        .then_with(|| a.payoff.id.cmp(&b.payoff.id))
        .then_with(|| a.payoff.scope.cmp(&b.payoff.scope))
}

/// Selects up to `limit` diverse pairs within one bucket (preserving input priority order).
fn fill_diverse_bucket(
    bucket: Vec<SynergyPair>,
    limit: usize,
    max_per_entity: usize,
    max_per_mechanic: Option<usize>,
    selected: &mut Vec<SynergyPair>,
    entity_counts: &mut HashMap<EntityKey, usize>,
    mech_counts: &mut HashMap<String, usize>,
) {
    let mut deferred = Vec::new();
    for pair in bucket {
        if selected.len() >= limit {
            return;
        }
        let ek = (
            pair.enabler.kind.clone(),
            pair.enabler.id.clone(),
            pair.enabler.scope.clone(),
        );
        let pk = (
            pair.payoff.kind.clone(),
            pair.payoff.id.clone(),
            pair.payoff.scope.clone(),
        );
        let ec = entity_counts.get(&ek).copied().unwrap_or(0);
        let pc = entity_counts.get(&pk).copied().unwrap_or(0);
        let mc_ok = max_per_mechanic
            .is_none_or(|cap| mech_counts.get(&pair.mechanic).copied().unwrap_or(0) < cap);
        if mc_ok && ec < max_per_entity && pc < max_per_entity {
            if max_per_mechanic.is_some() {
                *mech_counts.entry(pair.mechanic.clone()).or_insert(0) += 1;
            }
            *entity_counts.entry(ek).or_insert(0) += 1;
            *entity_counts.entry(pk).or_insert(0) += 1;
            selected.push(pair);
        } else {
            deferred.push(pair);
        }
    }
    for pair in deferred {
        if selected.len() >= limit {
            break;
        }
        selected.push(pair);
    }
}

/// Selects up to `limit` pairs while preserving verified-first ordering and preventing any single
/// entity from dominating the top results.
fn select_diverse_pairs(
    sorted_pairs: Vec<SynergyPair>,
    limit: usize,
    max_per_entity: usize,
) -> Vec<SynergyPair> {
    if limit == 0 || sorted_pairs.is_empty() {
        return Vec::new();
    }
    let (verified_pairs, unverified_pairs): (Vec<_>, Vec<_>) =
        sorted_pairs.into_iter().partition(|p| p.verified);
    let mut selected = Vec::with_capacity(limit);
    let mut entity_counts: HashMap<EntityKey, usize> = HashMap::new();
    let mut mech_counts: HashMap<String, usize> = HashMap::new();
    fill_diverse_bucket(
        verified_pairs,
        limit,
        max_per_entity,
        None,
        &mut selected,
        &mut entity_counts,
        &mut mech_counts,
    );
    fill_diverse_bucket(
        unverified_pairs,
        limit,
        max_per_entity,
        None,
        &mut selected,
        &mut entity_counts,
        &mut mech_counts,
    );
    selected
}

/// Selects up to `limit` pairs across multiple mechanics so the default overview stays diverse
/// while strictly keeping verified pairs ahead of unverified pairs.
fn select_cross_mechanic_pairs(sorted_pairs: Vec<SynergyPair>, limit: usize) -> Vec<SynergyPair> {
    if limit == 0 || sorted_pairs.is_empty() {
        return Vec::new();
    }
    let (verified_pairs, unverified_pairs): (Vec<_>, Vec<_>) =
        sorted_pairs.into_iter().partition(|p| p.verified);
    let mut selected = Vec::with_capacity(limit);
    let mut mech_counts: HashMap<String, usize> = HashMap::new();
    let mut entity_counts: HashMap<EntityKey, usize> = HashMap::new();
    let max_per_mechanic = (limit / 6).clamp(2, 4);
    fill_diverse_bucket(
        verified_pairs,
        limit,
        2,
        Some(max_per_mechanic),
        &mut selected,
        &mut entity_counts,
        &mut mech_counts,
    );
    fill_diverse_bucket(
        unverified_pairs,
        limit,
        2,
        Some(max_per_mechanic),
        &mut selected,
        &mut entity_counts,
        &mut mech_counts,
    );
    selected
}

fn summarize_excluded(mut excluded: Vec<ExcludedEntityRef>) -> FilteredUnverifiedSummary {
    excluded.sort_by(|a, b| {
        category_rank(&a.category)
            .cmp(&category_rank(&b.category))
            .then_with(|| b.coverage_counts.full.cmp(&a.coverage_counts.full))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
            .then_with(|| a.scope.cmp(&b.scope))
    });

    let mut summary = FilteredUnverifiedSummary {
        total_filtered: excluded.len(),
        ..Default::default()
    };
    for ex in &excluded {
        match ex.coverage_status {
            CoverageOverallStatus::Partial => summary.partial_count += 1,
            CoverageOverallStatus::None => summary.none_count += 1,
            CoverageOverallStatus::NoLines => summary.no_lines_count += 1,
            CoverageOverallStatus::Full => {}
        }
        *summary.by_kind.entry(ex.kind.clone()).or_insert(0) += 1;
    }
    summary.sample_excluded = excluded.into_iter().take(10).collect();
    summary
}

// ---------------------------------------------------------------------------
// Linguistic role classifier (enabler vs payoff over PoE 2 stat text & tags)
// ---------------------------------------------------------------------------

struct RoleClassification {
    role: SynergyRole,
    enabler_score: f64,
    payoff_score: f64,
    matched_lines: Vec<String>,
    role_reasons: Vec<String>,
}

struct RoleClassifierInput<'a> {
    kind: &'a str,
    category: &'a str,
    mechanic_id: &'a str,
    name: &'a str,
    tags: &'a [String],
    all_lines: &'a [String],
    match_terms: &'a [String],
    defensive_mechanic: bool,
}

fn classify_candidate_role(input: RoleClassifierInput<'_>) -> Option<RoleClassification> {
    let RoleClassifierInput {
        kind,
        category,
        mechanic_id,
        name,
        tags,
        all_lines,
        match_terms,
        defensive_mechanic,
    } = input;
    let mut matched_lines: Vec<String> = Vec::new();
    for line in all_lines {
        let lower = line.to_ascii_lowercase();
        let searchable = if kind == "support" {
            strip_support_restriction_sentences(&lower)
        } else {
            lower.clone()
        };
        if searchable.is_empty() || !line_matches_any_term(&searchable, match_terms) {
            continue;
        }
        // Skip lines that only mention the mechanic after "instead of" (e.g. Three Dragons'
        // "Cold Damage ... instead of Chill Magnitude or Freeze Buildup" when querying freeze).
        if let Some((before_instead, _after)) = searchable.split_once("instead of")
            && !line_matches_any_term(before_instead, match_terms)
        {
            continue;
        }
        // Skip lines converting this mechanic away via "instead apply to" or "apply to ... instead"
        // (e.g. Pin's Stun->Pin conversion on `stun`, Kaltenhalt's Stun->Freeze conversion on `stun`).
        if searchable.contains("instead")
            && !searchable.contains("and vice versa")
            && let Some((before_apply, after_apply)) = searchable.split_once("apply to")
            && line_matches_any_term(before_apply, match_terms)
            && !line_matches_any_term(after_apply, match_terms)
        {
            continue;
        }
        // Skip "Cannot use <mechanic>" or "Cannot <mechanic>" blockers (e.g. Oasis's "Cannot use
        // Charms" on `charm`, Saffell's Frame's "Cannot Block" on `block`).
        if let Some((_, after_cannot_use)) = searchable.split_once("cannot use ") {
            let clause = after_cannot_use
                .split(['.', ';', '\n'])
                .next()
                .unwrap_or(after_cannot_use);
            if line_matches_any_term(clause, match_terms) {
                continue;
            }
        }
        if searchable.trim() == "cannot block" && line_matches_any_term("block", match_terms) {
            continue;
        }
        matched_lines.push(line.clone());
    }

    // Check if the entity matched via name/tags even if individual lines use alternate phrasing.
    let name_lower = name.to_ascii_lowercase();
    let tag_or_name_matched = line_matches_any_term(&name_lower, match_terms)
        || tags
            .iter()
            .any(|t| line_matches_any_term(&t.to_ascii_lowercase(), match_terms));

    if matched_lines.is_empty() && !tag_or_name_matched {
        return None;
    }
    if matched_lines.is_empty() {
        matched_lines = all_lines.iter().take(4).cloned().collect();
    }

    let mut enabler_score = 0.0f64;
    let mut payoff_score = 0.0f64;
    let mut enabler_reasons: Vec<String> = Vec::new();
    let mut payoff_reasons: Vec<String> = Vec::new();
    let push_unique_reason = |dst: &mut Vec<String>, r: &str| -> bool {
        if dst.iter().any(|existing| existing == r) {
            false
        } else {
            dst.push(r.to_string());
            true
        }
    };

    // Inspect GGG's own gem/support tags first.
    let has_tag = |needle: &str| tags.iter().any(|t| t.eq_ignore_ascii_case(needle));
    if has_tag("payoff") && push_unique_reason(&mut payoff_reasons, "tag:payoff") {
        payoff_score += 4.0;
    }
    if has_tag("detonator") && push_unique_reason(&mut payoff_reasons, "tag:detonator") {
        payoff_score += 3.5;
    }
    if has_tag("herald") && push_unique_reason(&mut payoff_reasons, "tag:herald") {
        payoff_score += 2.0;
    }
    if has_tag("remnant")
        && match_terms.iter().any(|t| t.contains("remnant") || t.contains("infusion"))
        && push_unique_reason(&mut enabler_reasons, "tag:remnant")
    {
        enabler_score += 1.5;
    }

    let mut non_defensive_lines = 0usize;
    for line in &matched_lines {
        let lower = line.to_ascii_lowercase();

        if !defensive_mechanic && is_self_mitigation_line(&lower) {
            continue;
        }
        non_defensive_lines += 1;

        // --- Payoff cues ---
        if contains_any(
            &lower,
            &["consume ", "consumes ", "consuming ", "consumed ", "expend ", "expending "],
        ) && !contains_any(
            &lower,
            &["cannot consume ", "prevents them from consuming ", "prevents it from consuming "],
        ) && push_unique_reason(&mut payoff_reasons, "consumes mechanic")
        {
            payoff_score += 4.5;
        }
        if contains_any(&lower, &["aggravat"])
            && push_unique_reason(&mut payoff_reasons, "aggravates ailment")
        {
            payoff_score += 4.0;
        }
        if contains_any(&lower, &["detonat", "explod", "explosion"])
            && push_unique_reason(&mut payoff_reasons, "triggers detonation/explosion")
        {
            payoff_score += 3.5;
        }
        if contains_any(
            &lower,
            &[
                "against frozen",
                "against shocked",
                "against ignited",
                "against bleeding",
                "against poisoned",
                "against cursed",
                "against pinned",
                "against blinded",
                "against heavy stunned",
                "against stunned",
                "against targets with",
                "against enemies with",
                "enemies frozen by you",
                "enemies shocked by you",
                "enemies ignited by you",
                "enemies cursed by you",
                "enemies with fully broken armour",
                "enemies with broken armour",
                "targets with broken armour",
                "on hitting a bleeding",
                "on hitting a parried",
                "hitting a parried",
                "hitting a bleeding",
                "hitting a frozen",
                "hitting a shocked",
                "hitting a poisoned",
                "hit a chilled or frozen",
                "hit a frozen",
                "hit a shocked",
                "hit a bleeding",
                "hit a poisoned",
                "hitting an enemy affected by",
                "affected by the same ailment",
                "affected by a lightning ailment",
                "killing blows with supported skills on",
                "killing an enemy with blood loss",
                "killing shocked enemies",
                "shattering an enemy",
                "cursed enemies killed",
                "bleeding enemies you kill",
                "primed for freeze",
                "primed for stun",
                "primed for heavy stun",
                "primed for electrocut",
                "freeze primed enemies",
                "enemies that are primed",
                "enemies which are primed",
                "while primed",
            ],
        ) && push_unique_reason(&mut payoff_reasons, "scales/triggers against affected targets")
        {
            payoff_score += 4.0;
        }
        if contains_any(
            &lower,
            &[
                "when you freeze",
                "when you shock",
                "when you ignite",
                "when you pin",
                "when you electrocute",
                "when you break",
                "fully breaking an enemy's armour grants",
                "when you consume",
                "when you critically hit",
                "on critically",
                "on freezing",
                "on shocking",
                "on igniting",
                "on blocking",
                "when you block",
                "after you retaliate",
                "deal your thorns damage",
            ],
        ) && push_unique_reason(&mut payoff_reasons, "triggers payoff on mechanic event")
        {
            payoff_score += 3.8;
        }
        if contains_any(
            &lower,
            &[
                "per frenzy charge",
                "per power charge",
                "per endurance charge",
                "per rage",
                "per poison",
                "per curse",
                "per minion",
                "per totem",
                "for each frenzy charge",
                "for each power charge",
                "for each endurance charge",
                "for each rage",
                "for each minion",
                "for each totem",
                "for each ailment",
            ],
        ) && push_unique_reason(&mut payoff_reasons, "scales per stack/charge/entity")
        {
            payoff_score += 3.6;
        }
        if (contains_any(
            &lower,
            &[
                "increased effect of fully broken armour",
                "increased effect of shock",
                "increased effect of withered",
                "increased curse effect",
                "also increases",
                "increases all damage taken",
                "ignore non-negative elemental resistances",
                "is more effective against",
                "pierce enemies with",
                "increased magnitude of",
                "more magnitude",
                "more bleeding damage",
                "more poison damage",
                "more ignite damage",
                "critical damage bonus",
            ],
        ) || is_enemy_damage_taken_line(&lower))
            && push_unique_reason(&mut payoff_reasons, "amplifies mechanic payoff/damage taken")
        {
            payoff_score += 2.6;
        }

        // --- Enabler cues ---
        if !line_negates_inflict_or_buildup(&lower)
            && contains_any(
                &lower,
                &[
                    "inflicts ",
                    "inflicting ",
                    "to inflict ",
                    "hits inflict ",
                    "skills inflict ",
                    "causing bleeding",
                    "causing poison",
                    "causing ignite",
                    "causing shock",
                    "causing freeze",
                    "causing electrocut",
                    "causing pin",
                    "causing blind",
                    "causing impale",
                    "causing withered",
                    "cause bleeding",
                    "cause poison",
                    "cause ignite",
                    "cause shock",
                    "cause freeze",
                    "cause electrocut",
                    "cause pin",
                    "cause blind",
                    "cause impale",
                    "also contributes to",
                    "contributes to flammability",
                    "contributes to freeze",
                    "contributes to shock",
                    "contributes to electrocute",
                ],
            )
            && push_unique_reason(&mut enabler_reasons, "inflicts/contributes to mechanic")
        {
            enabler_score += 3.8;
        }
        if !line_negates_buildup(&lower)
            && (contains_word_exact(&lower, "buildup")
                || contains_any(
                    &lower,
                    &[
                        "flammability magnitude",
                        "chance to shock",
                        "chance to ignite",
                        "chance to poison",
                        "chance to bleed",
                        "chance to inflict",
                        "chance to apply",
                        "chance to gain",
                        "chance to blind",
                        "chance to block",
                        "increased block chance",
                        "more likely to be inflicted",
                    ],
                ))
            && push_unique_reason(&mut enabler_reasons, "builds up / increases chance")
        {
            enabler_score += 3.4;
        }
        if contains_any(
            &lower,
            &[
                "hits break ",
                "break enemy armour",
                "break armour",
                "more armour",
                "increased armour",
                "breaks armour",
                "breaking armour",
            ],
        ) && lower.contains("break")
            && !contains_any(
                &lower,
                &[
                    "preventing it from breaking armour",
                    "preventing them from breaking armour",
                    "cannot break armour",
                    "cannot break ",
                ],
            )
            && push_unique_reason(&mut enabler_reasons, "breaks enemy armour")
        {
            enabler_score += 3.8;
        }
        if contains_any(
            &lower,
            &[
                "grants you a frenzy charge",
                "grants you a power charge",
                "grants you an endurance charge",
                "grants a frenzy charge",
                "grants a power charge",
                "grants an endurance charge",
                "gain a frenzy charge",
                "gain a power charge",
                "gain an endurance charge",
                "gain frenzy charge",
                "gain power charge",
                "gain endurance charge",
                "gain rage",
                "grants rage",
                "grants up to your maximum rage",
                "generate rage",
                "fuel your rage",
                "igniting enemies",
                "leaves behind an infusion remnant",
                "create a blood remnant",
                "spawn a ",
                "spawns a ",
                "create chilled ground",
                "leave chilled ground",
                "apply an additional curse",
                "apply exposure",
                "applies exposure",
                "inflict withered",
                "apply withered",
                "withered on hit",
                "physical thorns damage",
                "to thorns damage",
                "summon ",
                "summons ",
                "raise ",
                "raises ",
                "manifest ",
                "place a ",
                "places a ",
                "place totems",
                "create totems",
                "creates totems",
                "enter stealth",
                "gain stealth",
                "grants stealth",
                "pinning those enemies",
                "pinning enemies",
                "blinds and ignites",
                "blinds enemies",
                "cursed ground",
            ],
        ) && !line_negates_inflict_or_buildup(&lower)
            && push_unique_reason(&mut enabler_reasons, "generates resource/status/entity")
        {
            enabler_score += 4.0;
        }
        if contains_any(&lower, &["increased critical hit chance", "base critical hit chance"])
            && !lower.contains("cannot deal critical")
            && push_unique_reason(&mut enabler_reasons, "enables critical hits")
        {
            enabler_score += 3.0;
        }
        if contains_any(&lower, &["presence radius", "presence area of effect"])
            && push_unique_reason(&mut enabler_reasons, "expands presence coverage")
        {
            enabler_score += 3.0;
        }
        if contains_any(&lower, &["charm charges", "charm slots", "additional charm"])
            && push_unique_reason(&mut enabler_reasons, "enables charm uptime/capacity")
        {
            enabler_score += 3.0;
        }
        if contains_any(&lower, &["weapon set", "weapon swap speed"])
            && push_unique_reason(&mut enabler_reasons, "enables weapon-set interaction")
        {
            enabler_score += 2.5;
        }
    }

    // If a support explicitly forbids Supported Skills from inflicting/breaking/causing this
    // mechanic, never classify it as an Enabler for that mechanic (e.g. Bleed IV, Biting Frost).
    if kind == "support" && support_blocks_mechanic(all_lines, mechanic_id, match_terms) {
        enabler_score = 0.0;
        enabler_reasons.clear();
    }

    // If every matching line was purely self-defensive (e.g. "Freeze Threshold", "Cannot be Ignited")
    // and no explicit tag signal fired, filter out as non-synergy defensive text.
    if non_defensive_lines == 0 && enabler_score == 0.0 && payoff_score == 0.0 {
        return None;
    }

    // Gentle fallback when a mechanic matched cleanly (e.g. `totem`, `minion`, custom queries)
    // without triggering one of the specific verb cues above.
    if enabler_score == 0.0 && payoff_score == 0.0 {
        match kind {
            "gem" => {
                enabler_score = 2.0;
                enabler_reasons.push("active skill matching mechanic".to_string());
            }
            "support" | "unique" => {
                payoff_score = 2.0;
                payoff_reasons.push("modifier/item scaling mechanic".to_string());
            }
            "passive" => {
                if category == "keystone"
                    || category == "ascendancy_notable"
                    || category == "ascendancy_option"
                {
                    payoff_score = 2.2;
                    payoff_reasons.push("keystone/ascendancy scaling mechanic".to_string());
                } else {
                    payoff_score = 1.6;
                    payoff_reasons.push("notable/passive scaling mechanic".to_string());
                }
            }
            _ => return None,
        }
    }

    let role = if enabler_score > 0.0 && payoff_score > 0.0 {
        // Determine role before capping per-entity scores so dominant enablers/payoffs stay crisp.
        let hi = enabler_score.max(payoff_score);
        let lo = enabler_score.min(payoff_score);
        if lo >= hi * 0.45 {
            SynergyRole::Both
        } else if enabler_score >= payoff_score {
            SynergyRole::Enabler
        } else {
            SynergyRole::Payoff
        }
    } else if enabler_score > 0.0 {
        SynergyRole::Enabler
    } else {
        SynergyRole::Payoff
    };

    const MAX_ENTITY_ROLE_SCORE: f64 = 8.0;
    let capped_enabler = enabler_score.min(MAX_ENTITY_ROLE_SCORE);
    let capped_payoff = payoff_score.min(MAX_ENTITY_ROLE_SCORE);

    let mut reasons = Vec::new();
    for r in payoff_reasons.into_iter().chain(enabler_reasons) {
        if !reasons.iter().any(|existing| existing == &r) {
            reasons.push(r);
        }
    }

    Some(RoleClassification {
        role,
        enabler_score: capped_enabler,
        payoff_score: capped_payoff,
        matched_lines: matched_lines.into_iter().take(4).collect(),
        role_reasons: reasons,
    })
}

fn strip_support_restriction_sentences(lower: &str) -> String {
    lower
        .split(['.', ';'])
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && !s.starts_with("cannot support ")
                && !s.starts_with("does not support ")
        })
        .collect::<Vec<_>>()
        .join(". ")
}

fn contains_word_exact(haystack: &str, word: &str) -> bool {
    haystack
        .split(|c: char| !c.is_alphanumeric())
        .any(|tok| tok == word)
}

fn is_enemy_damage_taken_line(lower: &str) -> bool {
    if !(contains_word_exact(lower, "take") || contains_word_exact(lower, "taken")) {
        return false;
    }
    if contains_any(
        lower,
        &[
            "you take",
            "minions take",
            "minions from",
            "allies take",
            "totems take",
            "doesn't cause you to take",
            "less damage",
            "reduced damage",
            "take no ",
            "take fire damage",
            "when you take",
            "damage you take",
        ],
    ) {
        return false;
    }
    if contains_any(lower, &["increased damage taken", "more damage taken"]) {
        return true;
    }
    lower.contains("damage")
        && contains_any(lower, &["increased", "more", "additional"])
        && contains_any(
            lower,
            &[
                "enemies",
                "targets",
                "causing them to take",
                "making it take",
                "parried enemies take",
            ],
        )
}

fn line_negates_inflict_or_buildup(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "cannot inflict",
            "cannot cause",
            "cannot contribute",
            "cannot ignite",
            "cannot freeze",
            "cannot shock",
            "cannot apply ",
            "cannot generate ",
            "unable to inflict",
            "unable to ignite",
            "unable to stun",
            "unable to break",
            "making them unable to",
            "making it unable to",
            "preventing them from inflicting",
            "preventing it from inflicting",
            "preventing it from breaking",
            "preventing them from breaking",
            "doesn't cause you to",
        ],
    )
}

fn line_negates_buildup(lower: &str) -> bool {
    line_negates_inflict_or_buildup(lower)
        || contains_any(
            lower,
            &[
                "cannot reach 100%",
                "causes you to accumulate",
                "cause heavy stun buildup",
                "less stun buildup",
                "less freeze buildup",
                "less pin buildup",
                "less electrocut",
                "instead apply to",
                "instead of",
            ],
        )
}

fn support_blocks_mechanic(
    all_lines: &[String],
    mechanic_id: &str,
    match_terms: &[String],
) -> bool {
    const BLOCKER_PREFIXES: &[&str] = &[
        "supported skills cannot ",
        "supported attacks cannot ",
        "supported spells cannot ",
        "cannot themselves ",
        "preventing it from ",
        "preventing them from ",
        "prevents them from ",
        "prevents it from ",
        "making them unable to ",
        "making it unable to ",
        "be unable to ",
    ];

    for line in all_lines {
        let lower = line.to_ascii_lowercase();
        for sentence in lower.split(['.', ';', '\n']) {
            let s = sentence.trim();
            if s.is_empty() || s.starts_with("cannot support ") || s.starts_with("does not support ") {
                continue;
            }
            for prefix in BLOCKER_PREFIXES {
                if let Some((_, rest)) = s.split_once(prefix) {
                    let clause = rest.split(',').next().unwrap_or(rest).trim();
                    if clause.starts_with("consume ") || clause.starts_with("consuming ") {
                        continue;
                    }
                    if blocker_clause_matches_mechanic(clause, mechanic_id, match_terms) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn blocker_clause_matches_mechanic(
    clause: &str,
    mechanic_id: &str,
    match_terms: &[String],
) -> bool {
    if line_matches_any_term(clause, match_terms) {
        return true;
    }
    if matches!(
        mechanic_id,
        "ignite" | "freeze" | "shock" | "electrocute"
    ) && clause.contains("elemental ailment")
    {
        return true;
    }
    match mechanic_id {
        "block" => contains_any(clause, &["parr", "block"]),
        "stun" => contains_any(clause, &["stun", "heavy stun"]),
        "armour-break" => contains_any(clause, &["break armour", "broken armour"]),
        "bleed" => contains_any(clause, &["bleed", "blood loss"]),
        "ignite" => clause.contains("ignit"),
        "freeze" => contains_any(clause, &["freez", "frozen"]),
        "shock" => clause.contains("shock"),
        "electrocute" => clause.contains("electrocut"),
        "poison" => clause.contains("poison"),
        "pin" => clause.contains("pin"),
        "blind" => clause.contains("blind"),
        "critical" => clause.contains("critical"),
        "frenzy-charge" => clause.contains("frenzy charge"),
        "power-charge" => clause.contains("power charge"),
        "endurance-charge" => clause.contains("endurance charge"),
        _ => false,
    }
}

fn is_self_mitigation_line(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "on you",
            "against you",
            "cannot be frozen",
            "cannot be shocked",
            "cannot be ignited",
            "cannot be chilled",
            "cannot be poisoned",
            "cannot be bled",
            "cannot be stunned",
            "cannot be electrocuted",
            "cannot be blinded",
            "cannot be pinned",
            "cannot be cursed",
            "immune to ",
            "when you become ",
            "when you start bleeding",
            "freeze threshold",
            "stun threshold",
            "ailment threshold",
            "electrocute threshold",
            "while frozen",
            "while shocked",
            "while ignited",
            "while bleeding",
            "while poisoned",
            "while cursed",
            "while blinded",
            "while you are frozen",
            "while you are shocked",
            "while you are ignited",
            "while you are bleeding",
            "while you are poisoned",
            "reduced duration of bleeding on you",
            "reduced duration of ignite on you",
            "reduced duration of shock on you",
            "reduced duration of poison on you",
            "reduced effect of chill on you",
            "reduced effect of curses on you",
            "reduced effect of shock on you",
            "reduced critical damage bonus",
            "extra damage from critical hits",
            "hits against you",
            "minions from supported skills cannot be damaged",
        ],
    )
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn line_matches_any_term(lower: &str, terms: &[String]) -> bool {
    terms.iter().any(|t| {
        if t.len() <= 3 {
            contains_word_prefix(lower, t)
        } else {
            lower.contains(t.as_str())
        }
    })
}

fn contains_word_prefix(haystack: &str, prefix: &str) -> bool {
    haystack
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w.starts_with(prefix))
}

fn extract_custom_match_terms(raw: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    let lower = raw.to_ascii_lowercase();
    let cleaned = lower.replace(['"', '*'], "");
    for tok in cleaned.split(|c: char| !c.is_alphanumeric()) {
        if tok.len() >= 2 && !matches!(tok, "and" | "or" | "of" | "the" | "to" | "on" | "in") {
            let s = tok.to_string();
            if !terms.contains(&s) {
                terms.push(s);
            }
        }
    }
    if terms.is_empty() && !cleaned.trim().is_empty() {
        terms.push(cleaned.trim().to_string());
    }
    terms
}

// ---------------------------------------------------------------------------
// Entity extraction helpers (tags, stat lines, categories, domain terms)
// ---------------------------------------------------------------------------

fn classify_entity_category(kind: &str, json_val: &JsonValue) -> &'static str {
    match kind {
        "gem" => "gem",
        "support" => "support",
        "unique" => "unique",
        "passive" => {
            let Some(obj) = json_val.as_object() else {
                return "passive";
            };
            let is_keystone = json_bool(obj, "isKeystone");
            let is_notable = json_bool(obj, "isNotable");
            let is_mc_opt = json_bool(obj, "isMultipleChoiceOption");
            let is_asc = obj
                .get("ascendancyId")
                .and_then(JsonValue::as_str)
                .is_some_and(|s| !s.is_empty());
            if is_keystone {
                "keystone"
            } else if is_asc && is_notable {
                "ascendancy_notable"
            } else if is_asc && is_mc_opt {
                "ascendancy_option"
            } else if is_asc {
                "ascendancy_passive"
            } else if is_notable {
                "notable"
            } else {
                "passive"
            }
        }
        _ => "other",
    }
}

fn category_rank(cat: &str) -> u8 {
    match cat {
        "gem" => 0,
        "unique" => 1,
        "keystone" => 2,
        "ascendancy_notable" => 3,
        "ascendancy_option" => 4,
        "support" => 5,
        "notable" => 6,
        "ascendancy_passive" => 7,
        _ => 8,
    }
}

fn push_unique_line(out: &mut Vec<String>, line: String) {
    let trimmed = line.trim().to_string();
    if !trimmed.is_empty() && !out.iter().any(|existing| existing == &trimmed) {
        out.push(trimmed);
    }
}

fn push_split_lines(out: &mut Vec<String>, text: &str, strip_pob: bool) {
    for sub in text.lines() {
        let cleaned = if strip_pob {
            strip_leading_pob_tags(sub.trim())
        } else {
            sub.trim().to_string()
        };
        push_unique_line(out, cleaned);
    }
}

fn extract_entity_text_lines(kind: &str, name: &str, json_val: &JsonValue) -> Vec<String> {
    let Some(obj) = json_val.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();

    match kind {
        "gem" | "support" => {
            if let Some(desc) = json_str(obj, "description") {
                push_split_lines(&mut out, desc, false);
            }
            for desc in json_str_vec(obj, "additional_descriptions") {
                push_split_lines(&mut out, &desc, false);
            }
            if let Some(stat_sets) = obj.get("stat_sets").and_then(JsonValue::as_array) {
                for ss in stat_sets {
                    if let Some(lines) = ss.get("described_lines").and_then(JsonValue::as_array) {
                        for l in lines.iter().filter_map(JsonValue::as_str) {
                            push_split_lines(&mut out, l, false);
                        }
                    }
                }
            }
            if out.is_empty() || obj.contains_key("_overlay") {
                if let Some(body) = json_str(obj, "body") {
                    push_split_lines(&mut out, body, true);
                }
                for l in json_str_vec(obj, "lines") {
                    push_split_lines(&mut out, &l, true);
                }
            }
        }
        "unique" => {
            for key in [
                "buff_lines",
                "enchant_lines",
                "rune_lines",
                "implicit_lines",
                "explicit_lines",
            ] {
                for l in json_str_vec(obj, key) {
                    push_split_lines(&mut out, &l, false);
                }
            }
            if out.is_empty()
                && let Some(raw) = json_str(obj, "raw")
            {
                let eff_name = if name.is_empty() {
                    json_str(obj, "name").unwrap_or("")
                } else {
                    name
                };
                let base_name = json_str(obj, "base_name");
                let (imp, exp) = extract_overlay_unique_lines_from_raw(raw, eff_name, base_name);
                for l in imp.into_iter().chain(exp) {
                    push_split_lines(&mut out, &l, false);
                }
            }
            if out.is_empty() || obj.contains_key("_overlay") {
                if let Some(body) = json_str(obj, "body") {
                    push_split_lines(&mut out, body, true);
                }
                for l in json_str_vec(obj, "lines") {
                    push_split_lines(&mut out, &l, true);
                }
                for key in ["implicit", "stat"] {
                    if let Some(s) = json_str(obj, key) {
                        push_split_lines(&mut out, s, true);
                    }
                }
            }
        }
        "passive" => {
            let clean = json_str_vec(obj, "clean_stats");
            if !clean.is_empty() {
                for l in clean {
                    push_split_lines(&mut out, &l, false);
                }
            } else {
                for s in json_str_vec(obj, "stats") {
                    let cleaned = clean_skilltree_stat_text(&s);
                    push_split_lines(&mut out, &cleaned, false);
                }
            }
            if out.is_empty()
                && let Some(veffs) = obj.get("variantEffects").and_then(JsonValue::as_array)
            {
                for eff in veffs {
                    if let Some(sarr) = eff.get("stats").and_then(JsonValue::as_array) {
                        for st in sarr.iter().filter_map(JsonValue::as_str) {
                            let cleaned = clean_skilltree_stat_text(st);
                            push_split_lines(&mut out, &cleaned, false);
                        }
                    }
                }
            }
            if out.is_empty() || obj.contains_key("_overlay") {
                if let Some(body) = json_str(obj, "body") {
                    push_split_lines(&mut out, body, true);
                }
                for l in json_str_vec(obj, "lines") {
                    push_split_lines(&mut out, &l, true);
                }
            }
        }
        _ => {}
    }
    out
}

fn extract_entity_tags(kind: &str, scope: &str, json_val: &JsonValue) -> Vec<String> {
    let Some(obj) = json_val.as_object() else {
        return Vec::new();
    };
    let mut tags = Vec::new();
    let mut push_unique = |val: &str| {
        if !val.is_empty() && !tags.iter().any(|t| t == val) {
            tags.push(val.to_string());
        }
    };

    match kind {
        "gem" | "support" => {
            for t in json_str_vec(obj, "tags") {
                push_unique(&t);
            }
        }
        "unique" => {
            for key in ["category", "item_type", "base_name", "league"] {
                if let Some(v) = json_str(obj, key) {
                    push_unique(v);
                }
            }
            for t in json_str_vec(obj, "tags") {
                push_unique(&t);
            }
        }
        "passive" => {
            push_unique(classify_entity_category(kind, json_val));
            if let Some(aid) = json_str(obj, "ascendancyId") {
                push_unique("ascendancy");
                push_unique(aid);
            }
            if let Some(aname) = json_str(obj, "ascendancy_name") {
                push_unique(aname);
            }
            if !scope.is_empty() {
                push_unique(scope);
            }
        }
        _ => {}
    }
    if obj.contains_key("_overlay") {
        for t in json_str_vec(obj, "tags") {
            push_unique(&t);
        }
        push_unique("overlay");
    }
    tags
}

fn collect_significant_tags(tags: &[String], skill_types: &BTreeSet<String>) -> BTreeSet<String> {
    const BOILERPLATE: &[&str] = &[
        "grants_active_skill",
        "support",
        "notable",
        "keystone",
        "passive",
        "anointable",
        "repeatable",
        "strength",
        "dexterity",
        "intelligence",
        "sustained",
        "conditional",
        "persistent",
        "buff",
        "ascendancy",
        "ascendancy_notable",
        "ascendancy_option",
        "ascendancy_passive",
    ];
    let mut out = BTreeSet::new();
    for t in tags {
        let low = t.to_ascii_lowercase();
        if !BOILERPLATE.contains(&low.as_str()) {
            out.insert(low);
        }
    }
    for st in skill_types {
        let low = st.to_ascii_lowercase();
        if matches!(
            low.as_str(),
            "attack"
                | "spell"
                | "melee"
                | "projectile"
                | "area"
                | "fire"
                | "cold"
                | "lightning"
                | "chaos"
                | "physical"
                | "minion"
                | "totem"
                | "curse"
                | "trap"
                | "grenade"
                | "warcry"
                | "shapeshift"
                | "strike"
                | "slam"
                | "bow"
                | "crossbow"
                | "spear"
                | "sword"
                | "quarterstaff"
                | "shield"
        ) {
            out.insert(low);
        }
    }
    out
}

fn collect_domain_terms(name: &str, lines: &[String], tags: &[String]) -> BTreeSet<String> {
    const DOMAIN_TERMS: &[(&str, &[&str])] = &[
        ("physical", &["physical"]),
        ("fire", &["fire", "ignite", "flammability", "burning"]),
        ("cold", &["cold", "freeze", "frozen", "chill", "shatter"]),
        ("lightning", &["lightning", "shock", "electrocute"]),
        ("chaos", &["chaos", "poison", "wither"]),
        ("bleeding", &["bleed", "blood loss", "incision"]),
        ("poison", &["poison"]),
        ("ignite", &["ignite", "ignited", "flammability"]),
        ("freeze", &["freeze", "frozen", "shatter"]),
        ("shock", &["shock"]),
        ("electrocute", &["electrocut"]),
        ("armour_break", &["broken armour", "break armour", "breaks armour", "armour break"]),
        ("pin", &["pinning", "pinned", "pin buildup"]),
        ("stun", &["stun"]),
        ("critical", &["critical"]),
        ("frenzy_charge", &["frenzy charge"]),
        ("power_charge", &["power charge"]),
        ("endurance_charge", &["endurance charge"]),
        ("rage", &["rage"]),
        ("thorns", &["thorns", "retaliat"]),
        ("curse", &["curse"]),
        ("wither", &["wither"]),
        ("exposure", &["exposure"]),
        ("remnant", &["remnant", "infusion"]),
        ("corpse", &["corpse"]),
        ("minion", &["minion", "companion"]),
        ("totem", &["totem"]),
        ("presence", &["presence"]),
        ("block", &["block", "parr"]),
        ("charm", &["charm"]),
        ("flask", &["flask"]),
        ("stealth", &["stealth", "ambush"]),
        ("impale", &["impal"]),
        ("blind", &["blind"]),
        ("attack", &["attack"]),
        ("spell", &["spell"]),
        ("melee", &["melee", "strike", "slam"]),
        ("projectile", &["projectile", "bow", "crossbow", "spear", "bolt", "arrow"]),
        ("energy_shield", &["energy shield"]),
        ("life", &["maximum life", "life flask", "life leech"]),
        ("mana", &["maximum mana", "mana flask"]),
    ];

    let mut blob = name.to_ascii_lowercase();
    blob.push(' ');
    for t in tags {
        blob.push_str(&t.to_ascii_lowercase());
        blob.push(' ');
    }
    for l in lines {
        blob.push_str(&l.to_ascii_lowercase());
        blob.push(' ');
    }

    let mut out = BTreeSet::new();
    for &(canonical, needles) in DOMAIN_TERMS {
        if needles.iter().any(|n| blob.contains(n)) {
            out.insert(canonical.to_string());
        }
    }
    out
}

fn json_bool(obj: &serde_json::Map<String, JsonValue>, key: &str) -> bool {
    obj.get(key).and_then(JsonValue::as_bool).unwrap_or(false)
}

fn json_str<'a>(obj: &'a serde_json::Map<String, JsonValue>, key: &str) -> Option<&'a str> {
    obj.get(key)
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
}

fn json_str_vec(obj: &serde_json::Map<String, JsonValue>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(JsonValue::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_mechanic_resolution_handles_aliases_and_case() {
        assert_eq!(resolve_saved_mechanic("Bleed").map(|q| q.id), Some("bleed"));
        assert_eq!(
            resolve_saved_mechanic("broken armour").map(|q| q.id),
            Some("armour-break")
        );
        assert_eq!(
            resolve_saved_mechanic("Frenzy Charges").map(|q| q.id),
            Some("frenzy-charge")
        );
        assert_eq!(
            resolve_saved_mechanic("ambush").map(|q| q.id),
            Some("stealth")
        );
        assert!(resolve_saved_mechanic("nonexistent_mechanic_xyz").is_none());
    }

    #[test]
    fn self_mitigation_guard_filters_defensive_ailment_lines() {
        assert!(is_self_mitigation_line("30% increased freeze threshold"));
        assert!(is_self_mitigation_line("cannot be ignited"));
        assert!(is_self_mitigation_line("+500 to armour while frozen"));
        assert!(!is_self_mitigation_line(
            "enemies frozen by you take 20% increased cold damage"
        ));
        assert!(!is_self_mitigation_line(
            "gain 25% of cold damage as extra fire damage against frozen targets"
        ));
    }

    #[test]
    fn role_classifier_distinguishes_enabler_and_payoff() {
        let terms = vec!["freez".to_string(), "frozen".to_string()];
        let enabler = classify_candidate_role(RoleClassifierInput {
            kind: "gem",
            category: "gem",
            mechanic_id: "freeze",
            name: "Freezing Shards",
            tags: &["cold".to_string(), "spell".to_string()],
            all_lines: &["100% more Freeze Buildup".to_string()],
            match_terms: &terms,
            defensive_mechanic: false,
        })
        .expect("enabler");
        assert_eq!(enabler.role, SynergyRole::Enabler);

        let payoff = classify_candidate_role(RoleClassifierInput {
            kind: "gem",
            category: "gem",
            mechanic_id: "freeze",
            name: "Fragmentation Rounds",
            tags: &["payoff".to_string(), "projectile".to_string()],
            all_lines: &["Bolts that hit a Frozen enemy Consume the Freeze and cause an explosion of shrapnel.".to_string()],
            match_terms: &terms,
            defensive_mechanic: false,
        })
        .expect("payoff");
        assert_eq!(payoff.role, SynergyRole::Payoff);

        let self_def = classify_candidate_role(RoleClassifierInput {
            kind: "passive",
            category: "notable",
            mechanic_id: "freeze",
            name: "Chillproof",
            tags: &["notable".to_string()],
            all_lines: &["30% increased Freeze Threshold".to_string()],
            match_terms: &terms,
            defensive_mechanic: false,
        });
        assert!(self_def.is_none());
    }
}
