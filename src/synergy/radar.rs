use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::WorkspacePaths;
use crate::db::{
    CoverageOverallStatus, CoverageStatusCounts, IndexDb, QueryOptions, default_db_path,
};

/// Default PoE 2 v1.0 Softcore Trade league (`AGENTS.md`).
pub const DEFAULT_LEAGUE: &str = "Conquerors of Wraeclast";

/// Default `poe.ninja` origin for PoE 2 endpoints (Q11).
pub const DEFAULT_POE_NINJA_BASE_URL: &str = "https://poe.ninja";

/// Local cache TTL matching poe.ninja's 5-minute public `Cache-Control` window.
pub const DEFAULT_CACHE_TTL_SECS: u64 = 300;

/// Descriptive User-Agent per poe.ninja API guidance.
pub const RADAR_USER_AGENT: &str = "poe2-build-lab/0.1.0 (local PoE 2 build-crafting toolkit)";

/// Options controlling `poe2lab radar` (§6.11, Q11).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RadarOptions {
    /// Target PoE 2 league name (default: `"Conquerors of Wraeclast"`).
    pub league: String,
    /// Optional skill gem or ascendancy/class filter.
    pub skill: Option<String>,
    /// Optional unique item or exchange item filter.
    pub unique: Option<String>,
    /// Force offline mode without attempting HTTP requests even if `radar-live` is compiled in.
    pub offline: bool,
    /// Optional override for the `poe.ninja` base URL (useful for testing/proxying).
    pub base_url: Option<String>,
    /// HTTP timeout in seconds when live requests are enabled (default: `10`).
    pub timeout_secs: u64,
    /// Optional local cache directory (defaults to `<workspace>/data/cache/poe_ninja`).
    pub cache_dir: Option<PathBuf>,
    /// Bypass local file cache reads/writes.
    pub no_cache: bool,
    /// Optional local JSON snapshot bundle (`RadarSnapshotBundle`) for deterministic offline runs.
    pub snapshot: Option<PathBuf>,
    /// Optional override for `data/poe2.db` used for local entity resolution.
    pub db_path: Option<PathBuf>,
}

impl Default for RadarOptions {
    fn default() -> Self {
        Self {
            league: DEFAULT_LEAGUE.to_string(),
            skill: None,
            unique: None,
            offline: false,
            base_url: None,
            timeout_secs: 10,
            cache_dir: None,
            no_cache: false,
            snapshot: None,
            db_path: None,
        }
    }
}

/// Overall execution status of a `poe2lab radar` call.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RadarStatus {
    /// All requested live `poe.ninja` endpoints succeeded directly over HTTP.
    Live,
    /// Served cleanly from fresh local cache (`<= 5 min` TTL).
    Cached,
    /// Loaded from an explicit `--snapshot` JSON file.
    Snapshot,
    /// Offline mode (either `--offline` passed or compiled without `--features radar-live`).
    Offline,
    /// Live mode attempted, but one or more endpoints were unreachable, errored, or unpopulated;
    /// degraded gracefully without failing.
    Degraded,
}

impl RadarStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Cached => "cached",
            Self::Snapshot => "snapshot",
            Self::Offline => "offline",
            Self::Degraded => "degraded",
        }
    }
}

/// Local `data/poe2.db` entity resolved for `--skill` or `--unique` so offline radar remains useful.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalEntityMatch {
    pub kind: String,
    pub id: String,
    pub scope: String,
    pub name: String,
    pub coverage_status: CoverageOverallStatus,
    pub coverage_counts: CoverageStatusCounts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// Local index cross-reference results for the requested filters.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalIndexLookup {
    pub db_available: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skill_matches: Vec<LocalEntityMatch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unique_matches: Vec<LocalEntityMatch>,
}

/// Single class or ascendancy popularity row from `poe.ninja/poe2/api/data/build-index-state`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClassShare {
    pub class_name: String,
    pub percentage: f64,
    pub trend: f64,
    pub rarity_tier: String,
}

/// Ladder snapshot for a PoE 2 league from `build-index-state`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LadderSnapshot {
    pub league_name: String,
    pub league_url: String,
    pub total_characters: u64,
    pub hardcore: bool,
    pub frozen: bool,
    pub class_distribution: Vec<ClassShare>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matching_classes: Vec<ClassShare>,
    pub skill_rarity_status: String,
    pub source: String,
}

/// Priced item row from `poe.ninja/poe2/api/economy/exchange/current/overview`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExchangePriceLine {
    pub id: String,
    pub name: String,
    pub category: String,
    pub primary_value: f64,
    pub primary_currency: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exalted_value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chaos_value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_primary_value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_pct: Option<f64>,
}

/// Economy snapshot from `poe.ninja`'s PoE 2 Currency Exchange API.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EconomySnapshot {
    pub primary_currency: String,
    pub secondary_currency: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rates: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories_queried: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched_items: Vec<ExchangePriceLine>,
    pub unique_pricing_status: String,
    pub source: String,
}

/// Complete structured output for `poe2lab radar` (§6.11, Q11).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RadarReport {
    pub status: RadarStatus,
    pub live_feature_enabled: bool,
    pub league: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unique_query: Option<String>,
    pub local_matches: LocalIndexLookup,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_ladder: Option<LadderSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub economy: Option<EconomySnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub api_shape_notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

// ---------------------------------------------------------------------------
// Wire schemas verified against live poe.ninja PoE 2 v1.0 endpoints (Q11)
// ---------------------------------------------------------------------------

/// Optional bundle format accepted by `--snapshot <file>` for deterministic offline testing.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RadarSnapshotBundle {
    #[serde(default)]
    pub build_index_state: Option<BuildIndexStatePayload>,
    #[serde(default)]
    pub exchange_overviews: BTreeMap<String, ExchangeOverviewPayload>,
}

/// JSON payload from `GET /poe2/api/data/build-index-state`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildIndexStatePayload {
    #[serde(default)]
    pub league_builds: Vec<LeagueBuildEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeagueBuildEntry {
    #[serde(default)]
    pub league_name: String,
    #[serde(default)]
    pub league_url: String,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub hardcore: bool,
    #[serde(default)]
    pub frozen: bool,
    #[serde(default)]
    pub statistics: Vec<LeagueClassStatistic>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeagueClassStatistic {
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub percentage: f64,
    #[serde(default)]
    pub trend: f64,
}

/// JSON payload from `GET /poe2/api/economy/exchange/current/overview?league=...&type=...`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangeOverviewPayload {
    #[serde(default)]
    pub core: ExchangeCore,
    #[serde(default)]
    pub lines: Vec<ExchangeRawLine>,
    #[serde(default)]
    pub items: Vec<ExchangeRawItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangeCore {
    #[serde(default)]
    pub primary: String,
    #[serde(default)]
    pub secondary: String,
    #[serde(default)]
    pub rates: BTreeMap<String, f64>,
    #[serde(default)]
    pub items: Vec<ExchangeRawItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangeRawLine {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub primary_value: f64,
    #[serde(default)]
    pub volume_primary_value: Option<f64>,
    #[serde(default)]
    pub sparkline: Option<ExchangeSparkline>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangeSparkline {
    #[serde(default)]
    pub total_change: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangeRawItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub category: String,
}

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

/// Runs `poe2lab radar`, cross-referencing `data/poe2.db` and (when enabled & reachable)
/// querying `poe.ninja`'s PoE 2 v1.0 endpoints with clean offline/degraded fallback (§6.11, Q11).
pub fn run_radar(paths: &WorkspacePaths, opts: &RadarOptions) -> Result<RadarReport> {
    let league = if opts.league.trim().is_empty() {
        DEFAULT_LEAGUE.to_string()
    } else {
        opts.league.trim().to_string()
    };
    let skill_query = opts
        .skill
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let unique_query = opts
        .unique
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let local_matches = lookup_local_index(
        paths,
        opts.db_path.as_deref(),
        skill_query.as_deref(),
        unique_query.as_deref(),
    );

    let api_shape_notes = vec![
        "Q11 PoE 2 poe.ninja endpoints: /poe2/api/data/build-index-state (league totals & class/ascendancy popularity) and /poe2/api/economy/exchange/current/overview (Currency Exchange pricing).".to_string(),
        "Per-skill character search on poe.ninja is closed/undocumented for third-party APIs; stash-tab unique equipment pricing is currently unpopulated on PoE 2 exchange.".to_string(),
    ];

    let live_feature_enabled = cfg!(feature = "radar-live");

    // 1. Explicit local snapshot bundle (always works offline and deterministically in tests).
    if let Some(snapshot_path) = opts.snapshot.as_deref() {
        let raw = fs::read_to_string(snapshot_path).with_context(|| {
            format!("failed to read radar snapshot {}", snapshot_path.display())
        })?;
        let bundle: RadarSnapshotBundle = serde_json::from_str(&raw).with_context(|| {
            format!("failed to parse radar snapshot JSON {}", snapshot_path.display())
        })?;
        return Ok(assemble_from_payloads(
            RadarStatus::Snapshot,
            live_feature_enabled,
            league,
            skill_query,
            unique_query,
            local_matches,
            bundle.build_index_state.as_ref(),
            &bundle.exchange_overviews,
            "snapshot",
            "snapshot",
            api_shape_notes,
            Vec::new(),
        ));
    }

    // 2. Offline mode (either `--offline` requested or compiled without `--features radar-live`).
    if opts.offline || !live_feature_enabled {
        let mut warnings = Vec::new();
        if opts.offline {
            warnings.push(
                "Offline mode requested (--offline); skipped live poe.ninja HTTP queries."
                    .to_string(),
            );
        } else {
            warnings.push(
                "Built without optional 'radar-live' feature (reqwest); running in clean offline mode. Rebuild with `--features radar-live` to query live poe.ninja endpoints."
                    .to_string(),
            );
        }
        return Ok(RadarReport {
            status: RadarStatus::Offline,
            live_feature_enabled,
            league,
            skill_query,
            unique_query,
            local_matches,
            build_ladder: None,
            economy: None,
            api_shape_notes,
            warnings,
        });
    }

    // 3. Live mode (compiled with `--features radar-live` and not `--offline`).
    #[cfg(feature = "radar-live")]
    {
        Ok(fetch_live_or_degraded(
            paths,
            opts,
            league,
            skill_query,
            unique_query,
            local_matches,
            api_shape_notes,
        ))
    }

    #[cfg(not(feature = "radar-live"))]
    unreachable!("handled by !live_feature_enabled branch above")
}

// ---------------------------------------------------------------------------
// Payload parsing & report assembly (compiled under all feature sets)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn assemble_from_payloads(
    base_status: RadarStatus,
    live_feature_enabled: bool,
    league: String,
    skill_query: Option<String>,
    unique_query: Option<String>,
    local_matches: LocalIndexLookup,
    build_state: Option<&BuildIndexStatePayload>,
    exchange_overviews: &BTreeMap<String, ExchangeOverviewPayload>,
    ladder_source: &str,
    economy_source: &str,
    api_shape_notes: Vec<String>,
    mut warnings: Vec<String>,
) -> RadarReport {
    let build_ladder = match build_state {
        Some(payload) => match parse_build_index_state(
            payload,
            &league,
            skill_query.as_deref(),
            ladder_source,
        ) {
            Some(ladder) => Some(ladder),
            None => {
                warnings.push(format!(
                    "League '{}' not found in poe.ninja build-index-state (available leagues may differ or not yet be indexed).",
                    league
                ));
                None
            }
        },
        None => None,
    };

    let economy = if !exchange_overviews.is_empty() {
        Some(parse_exchange_overviews(
            exchange_overviews,
            skill_query.as_deref(),
            unique_query.as_deref(),
            economy_source,
        ))
    } else {
        None
    };

    if let Some(ref econ) = economy
        && unique_query.is_some()
        && econ.matched_items.is_empty()
    {
        warnings.push(format!(
            "No live poe.ninja Currency Exchange pricing matched '{}'; PoE 2 unique equipment pricing is currently {}.",
            unique_query.as_deref().unwrap_or(""),
            econ.unique_pricing_status
        ));
    }

    let status = if base_status == RadarStatus::Snapshot {
        RadarStatus::Snapshot
    } else if base_status == RadarStatus::Degraded
        || (build_ladder.is_none() && economy.is_none())
        || (!warnings.is_empty() && (build_ladder.is_none() || economy.is_none()))
    {
        RadarStatus::Degraded
    } else {
        base_status
    };

    RadarReport {
        status,
        live_feature_enabled,
        league,
        skill_query,
        unique_query,
        local_matches,
        build_ladder,
        economy,
        api_shape_notes,
        warnings,
    }
}

/// Extracts a league's ladder class/ascendancy popularity snapshot from `build-index-state`.
pub fn parse_build_index_state(
    payload: &BuildIndexStatePayload,
    league: &str,
    skill_query: Option<&str>,
    source: &str,
) -> Option<LadderSnapshot> {
    let target = league.trim().to_ascii_lowercase();
    let entry = payload.league_builds.iter().find(|b| {
        b.league_name.trim().to_ascii_lowercase() == target
            || b.league_url.trim().to_ascii_lowercase() == target
    })?;

    let mut class_distribution: Vec<ClassShare> = entry
        .statistics
        .iter()
        .map(|s| ClassShare {
            class_name: s.class.clone(),
            percentage: round_2(s.percentage),
            trend: round_2(s.trend),
            rarity_tier: classify_rarity_tier(s.percentage).to_string(),
        })
        .collect();
    class_distribution.sort_by(|a, b| {
        b.percentage
            .total_cmp(&a.percentage)
            .then_with(|| a.class_name.cmp(&b.class_name))
    });

    let matching_classes: Vec<ClassShare> = match skill_query {
        Some(q) => {
            let needle = q.trim().to_ascii_lowercase();
            class_distribution
                .iter()
                .filter(|c| c.class_name.to_ascii_lowercase().contains(&needle))
                .cloned()
                .collect()
        }
        None => Vec::new(),
    };

    Some(LadderSnapshot {
        league_name: entry.league_name.clone(),
        league_url: entry.league_url.clone(),
        total_characters: entry.total,
        hardcore: entry.hardcore,
        frozen: entry.frozen,
        class_distribution,
        matching_classes,
        skill_rarity_status:
            "per_skill_api_unavailable_showing_league_class_popularity".to_string(),
        source: source.to_string(),
    })
}

/// Aggregates PoE 2 Currency Exchange overviews and filters for `--unique` / `--skill` items.
pub fn parse_exchange_overviews(
    overviews: &BTreeMap<String, ExchangeOverviewPayload>,
    skill_query: Option<&str>,
    unique_query: Option<&str>,
    source: &str,
) -> EconomySnapshot {
    // Anchor canonical primary/secondary currency from the Currency overview when populated
    // (or the first populated overview), and only merge rates denominated in the same primary
    // currency so cross-currency overviews never overwrite each other (L1).
    let anchor_payload = overviews
        .get("Currency")
        .filter(|p| !p.core.primary.is_empty() && !p.lines.is_empty())
        .or_else(|| {
            overviews
                .values()
                .find(|p| !p.core.primary.is_empty() && !p.lines.is_empty())
        });
    let (primary_currency, secondary_currency) = if let Some(anchor) = anchor_payload {
        (
            anchor.core.primary.clone(),
            if anchor.core.secondary.is_empty() {
                "exalted".to_string()
            } else {
                anchor.core.secondary.clone()
            },
        )
    } else {
        ("divine".to_string(), "exalted".to_string())
    };
    let mut rates: BTreeMap<String, f64> = BTreeMap::new();
    let mut categories_queried: Vec<String> = Vec::new();
    let mut all_lines: Vec<ExchangePriceLine> = Vec::new();
    let mut unique_category_populated = false;

    for (cat, payload) in overviews {
        categories_queried.push(cat.clone());
        if anchor_payload.is_some()
            && !payload.core.primary.is_empty()
            && !payload.lines.is_empty()
            && payload.core.primary.eq_ignore_ascii_case(&primary_currency)
        {
            for (k, &v) in &payload.core.rates {
                rates.insert(k.clone(), round_2(v));
            }
        }
        if cat.starts_with("Unique") && !payload.lines.is_empty() {
            unique_category_populated = true;
        }

        let mut item_meta: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
        for item in &payload.items {
            item_meta.insert(item.id.as_str(), (item.name.as_str(), item.category.as_str()));
        }
        for item in &payload.core.items {
            item_meta
                .entry(item.id.as_str())
                .or_insert((item.name.as_str(), item.category.as_str()));
        }

        let ex_rate = payload.core.rates.get("exalted").copied();
        let ch_rate = payload.core.rates.get("chaos").copied();
        let prim = if payload.core.primary.is_empty() {
            primary_currency.as_str()
        } else {
            payload.core.primary.as_str()
        };

        for line in &payload.lines {
            let (name, item_cat) = item_meta
                .get(line.id.as_str())
                .copied()
                .unwrap_or((line.id.as_str(), cat.as_str()));
            let exalted_value = if prim.eq_ignore_ascii_case("exalted") {
                Some(round_2(line.primary_value))
            } else {
                ex_rate.map(|r| round_2(line.primary_value * r))
            };
            let chaos_value = if prim.eq_ignore_ascii_case("chaos") {
                Some(round_2(line.primary_value))
            } else {
                ch_rate.map(|r| round_2(line.primary_value * r))
            };
            all_lines.push(ExchangePriceLine {
                id: line.id.clone(),
                name: name.to_string(),
                category: if item_cat.is_empty() {
                    cat.clone()
                } else {
                    item_cat.to_string()
                },
                primary_value: round_4(line.primary_value),
                primary_currency: prim.to_string(),
                exalted_value,
                chaos_value,
                volume_primary_value: line.volume_primary_value.map(round_2),
                change_pct: line
                    .sparkline
                    .as_ref()
                    .and_then(|s| s.total_change)
                    .map(round_2),
            });
        }
    }

    let filters: Vec<String> = [unique_query, skill_query]
        .into_iter()
        .flatten()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let mut matched_items: Vec<ExchangePriceLine> = if !filters.is_empty() {
        all_lines
            .into_iter()
            .filter(|line| {
                let name_low = line.name.to_ascii_lowercase();
                let id_low = line.id.to_ascii_lowercase();
                filters
                    .iter()
                    .any(|f| name_low.contains(f) || id_low.contains(f))
            })
            .collect()
    } else {
        // Without a specific filter, return the top exchange items by volume as market context.
        all_lines
    };

    matched_items.sort_by(|a, b| {
        b.volume_primary_value
            .unwrap_or(0.0)
            .total_cmp(&a.volume_primary_value.unwrap_or(0.0))
            .then_with(|| b.primary_value.total_cmp(&a.primary_value))
            .then_with(|| a.name.cmp(&b.name))
    });
    matched_items.truncate(15);

    let unique_pricing_status = if unique_category_populated {
        "populated".to_string()
    } else {
        "unpopulated_on_poe2_exchange".to_string()
    };

    EconomySnapshot {
        primary_currency,
        secondary_currency,
        rates,
        categories_queried,
        matched_items,
        unique_pricing_status,
        source: source.to_string(),
    }
}

/// Classifies a ladder percentage share into an easy-to-read originality/meta tier.
pub fn classify_rarity_tier(percentage: f64) -> &'static str {
    if percentage >= 7.0 {
        "meta"
    } else if percentage >= 4.0 {
        "popular"
    } else if percentage >= 1.5 {
        "moderate"
    } else {
        "niche"
    }
}

fn round_2(v: f64) -> f64 {
    if v.is_finite() {
        (v * 100.0).round() / 100.0
    } else {
        0.0
    }
}

fn round_4(v: f64) -> f64 {
    if v.is_finite() {
        (v * 10_000.0).round() / 10_000.0
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------------
// Local index lookup (`data/poe2.db`)
// ---------------------------------------------------------------------------

fn lookup_local_index(
    paths: &WorkspacePaths,
    db_override: Option<&Path>,
    skill_query: Option<&str>,
    unique_query: Option<&str>,
) -> LocalIndexLookup {
    let db_path = db_override
        .map(PathBuf::from)
        .unwrap_or_else(|| default_db_path(paths));
    if !db_path.exists() {
        return LocalIndexLookup::default();
    }
    let Ok(db) = IndexDb::open_readonly(&db_path) else {
        return LocalIndexLookup::default();
    };

    let mut out = LocalIndexLookup {
        db_available: true,
        ..Default::default()
    };

    if let Some(q) = skill_query {
        let mut ranked_hits: Vec<(u8, f64, LocalEntityMatch)> = Vec::new();
        for kind in ["gem", "support", "ascendancy"] {
            if let Ok(resp) = db.query(
                q,
                &QueryOptions {
                    kind: Some(kind.to_string()),
                    scope: None,
                    limit: 5,
                },
            ) {
                for h in resp.hits {
                    let tier = local_match_relevance_tier(q, &h.name, &h.id);
                    ranked_hits.push((
                        tier,
                        h.score,
                        LocalEntityMatch {
                            kind: h.kind,
                            id: h.id,
                            scope: h.scope,
                            name: h.name,
                            coverage_status: h.coverage_status,
                            coverage_counts: h.coverage_counts,
                            tags: h.tags,
                        },
                    ));
                }
            }
        }
        sort_and_truncate_local_matches(&mut ranked_hits, 8);
        out.skill_matches = ranked_hits.into_iter().map(|(_, _, m)| m).collect();
    }

    if let Some(q) = unique_query
        && let Ok(resp) = db.query(
            q,
            &QueryOptions {
                kind: Some("unique".to_string()),
                scope: None,
                limit: 8,
            },
        )
    {
        let mut ranked_hits: Vec<(u8, f64, LocalEntityMatch)> = resp
            .hits
            .into_iter()
            .map(|h| {
                let tier = local_match_relevance_tier(q, &h.name, &h.id);
                (
                    tier,
                    h.score,
                    LocalEntityMatch {
                        kind: h.kind,
                        id: h.id,
                        scope: h.scope,
                        name: h.name,
                        coverage_status: h.coverage_status,
                        coverage_counts: h.coverage_counts,
                        tags: h.tags,
                    },
                )
            })
            .collect();
        sort_and_truncate_local_matches(&mut ranked_hits, 8);
        out.unique_matches = ranked_hits.into_iter().map(|(_, _, m)| m).collect();
    }

    out
}

fn local_match_relevance_tier(query: &str, name: &str, id: &str) -> u8 {
    let q = query.trim().to_ascii_lowercase();
    let n = name.trim().to_ascii_lowercase();
    let i = id.trim().to_ascii_lowercase();
    if n == q || i == q {
        0
    } else if n.starts_with(&q) {
        1
    } else if n.contains(&q) {
        2
    } else {
        3
    }
}

fn sort_and_truncate_local_matches(
    ranked_hits: &mut Vec<(u8, f64, LocalEntityMatch)>,
    limit: usize,
) {
    ranked_hits.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.total_cmp(&a.1))
            .then_with(|| a.2.name.cmp(&b.2.name))
            .then_with(|| a.2.kind.cmp(&b.2.kind))
            .then_with(|| a.2.id.cmp(&b.2.id))
            .then_with(|| a.2.scope.cmp(&b.2.scope))
    });
    ranked_hits.truncate(limit);
}

/// Checks whether a cached file exists and is within `ttl`.
pub fn read_fresh_cache(path: &Path, ttl: Duration) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let age = SystemTime::now().duration_since(modified).ok()?;
    if age > ttl {
        return None;
    }
    fs::read_to_string(path).ok()
}

/// Persists a cache file best-effort (never failing the command on cache write issues).
pub fn write_cache_best_effort(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, body);
}

// ---------------------------------------------------------------------------
// Live HTTP client behind optional `radar-live` feature (`reqwest`)
// ---------------------------------------------------------------------------

#[cfg(feature = "radar-live")]
fn fetch_live_or_degraded(
    paths: &WorkspacePaths,
    opts: &RadarOptions,
    league: String,
    skill_query: Option<String>,
    unique_query: Option<String>,
    local_matches: LocalIndexLookup,
    api_shape_notes: Vec<String>,
) -> RadarReport {
    let base_url = opts
        .base_url
        .as_deref()
        .unwrap_or(DEFAULT_POE_NINJA_BASE_URL)
        .trim_end_matches('/');
    let cache_dir = opts
        .cache_dir
        .clone()
        .unwrap_or_else(|| paths.root.join("data").join("cache").join("poe_ninja"));
    let ttl = Duration::from_secs(DEFAULT_CACHE_TTL_SECS);

    let client = match reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(opts.timeout_secs.max(1)))
        .user_agent(RADAR_USER_AGENT)
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            return RadarReport {
                status: RadarStatus::Degraded,
                live_feature_enabled: true,
                league,
                skill_query,
                unique_query,
                local_matches,
                build_ladder: None,
                economy: None,
                api_shape_notes,
                warnings: vec![format!(
                    "Failed to initialize HTTP client for poe.ninja radar: {err}"
                )],
            };
        }
    };

    let mut warnings: Vec<String> = Vec::new();
    let mut used_live = false;
    let mut used_cache = false;
    let mut any_fetch_failed = false;

    // 1. Fetch build-index-state (league totals + class/ascendancy popularity).
    let ladder_url = format!("{base_url}/poe2/api/data/build-index-state");
    let ladder_cache = cache_dir.join("build-index-state.json");
    let (build_state, ladder_source): (Option<BuildIndexStatePayload>, &'static str) =
        match fetch_json_cached(&client, &ladder_url, &ladder_cache, ttl, opts.no_cache) {
            Ok((payload, from_cache)) => {
                if from_cache {
                    used_cache = true;
                    (Some(payload), "cache")
                } else {
                    used_live = true;
                    (Some(payload), "live")
                }
            }
            Err(err) => {
                any_fetch_failed = true;
                warnings.push(format!(
                    "poe.ninja build-index-state unavailable ({err}); degrading cleanly."
                ));
                (None, "unavailable")
            }
        };

    // 2. Fetch relevant PoE 2 Currency Exchange categories.
    let mut categories: Vec<&str> = vec!["Currency"];
    if skill_query.is_some() || unique_query.is_some() {
        categories.push("LineageSupportGems");
        categories.push("UncutGems");
    }
    if unique_query.is_some() {
        categories.extend([
            "UniqueArmour",
            "UniqueWeapon",
            "UniqueAccessory",
            "UniqueFlask",
            "UniqueJewel",
        ]);
    }

    let mut exchange_overviews: BTreeMap<String, ExchangeOverviewPayload> = BTreeMap::new();
    let mut econ_from_live = false;
    let mut econ_from_cache = false;
    let slug = sanitize_cache_key(&league);

    for cat in categories {
        let encoded_league = url_encode_query_component(&league);
        let url = format!(
            "{base_url}/poe2/api/economy/exchange/current/overview?league={encoded_league}&type={cat}"
        );
        let cache_file = cache_dir.join(format!("exchange_{slug}_{cat}.json"));
        match fetch_json_cached::<ExchangeOverviewPayload>(
            &client,
            &url,
            &cache_file,
            ttl,
            opts.no_cache,
        ) {
            Ok((payload, from_cache)) => {
                if from_cache {
                    econ_from_cache = true;
                    used_cache = true;
                } else {
                    econ_from_live = true;
                    used_live = true;
                }
                exchange_overviews.insert(cat.to_string(), payload);
            }
            Err(err) => {
                any_fetch_failed = true;
                warnings.push(format!(
                    "poe.ninja exchange overview ({cat}) unavailable ({err}); degrading cleanly."
                ));
            }
        }
    }

    let economy_source = match (econ_from_live, econ_from_cache) {
        (true, true) => "live+cache",
        (true, false) => "live",
        (false, true) => "cache",
        (false, false) => "unavailable",
    };

    let base_status = if any_fetch_failed {
        RadarStatus::Degraded
    } else if used_live {
        RadarStatus::Live
    } else if used_cache {
        RadarStatus::Cached
    } else {
        RadarStatus::Degraded
    };

    assemble_from_payloads(
        base_status,
        true,
        league,
        skill_query,
        unique_query,
        local_matches,
        build_state.as_ref(),
        &exchange_overviews,
        ladder_source,
        economy_source,
        api_shape_notes,
        warnings,
    )
}

#[cfg(feature = "radar-live")]
fn fetch_json_cached<T: for<'de> Deserialize<'de>>(
    client: &reqwest::blocking::Client,
    url: &str,
    cache_path: &Path,
    ttl: Duration,
    no_cache: bool,
) -> Result<(T, bool)> {
    if !no_cache
        && let Some(cached) = read_fresh_cache(cache_path, ttl)
        && let Ok(parsed) = serde_json::from_str::<T>(&cached)
    {
        return Ok((parsed, true));
    }

    let resp = client
        .get(url)
        .send()
        .with_context(|| format!("GET {url} failed"))?;
    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("GET {url} returned HTTP {}", status.as_u16());
    }
    let body = resp
        .text()
        .with_context(|| format!("failed reading response body from {url}"))?;
    let parsed: T = serde_json::from_str(&body)
        .with_context(|| format!("failed parsing JSON response from {url}"))?;
    if !no_cache {
        write_cache_best_effort(cache_path, &body);
    }
    Ok((parsed, false))
}

#[cfg(feature = "radar-live")]
fn sanitize_cache_key(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(feature = "radar-live")]
fn url_encode_query_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rarity_tier_thresholds_are_consistent() {
        assert_eq!(classify_rarity_tier(9.26), "meta");
        assert_eq!(classify_rarity_tier(5.10), "popular");
        assert_eq!(classify_rarity_tier(2.00), "moderate");
        assert_eq!(classify_rarity_tier(0.45), "niche");
    }

    #[test]
    fn build_index_state_parser_matches_league_and_sorts_classes() {
        let payload: BuildIndexStatePayload = serde_json::from_str(
            r#"{
                "leagueBuilds": [
                    {
                        "leagueName": "Conquerors of Wraeclast",
                        "leagueUrl": "conquerorsofwraeclast",
                        "total": 108140,
                        "hardcore": false,
                        "frozen": false,
                        "statistics": [
                            { "class": "Shadow", "percentage": 6.559, "trend": 0.2 },
                            { "class": "Duelist", "percentage": 9.257, "trend": 0.0 },
                            { "class": "Infiltrator", "percentage": 8.699, "trend": 1.1 }
                        ]
                    }
                ]
            }"#,
        )
        .expect("parse payload");

        let ladder =
            parse_build_index_state(&payload, "Conquerors of Wraeclast", Some("infiltrator"), "test")
                .expect("league matched");
        assert_eq!(ladder.total_characters, 108_140);
        assert_eq!(ladder.class_distribution[0].class_name, "Duelist");
        assert_eq!(ladder.class_distribution[0].rarity_tier, "meta");
        assert_eq!(ladder.matching_classes.len(), 1);
        assert_eq!(ladder.matching_classes[0].class_name, "Infiltrator");
    }

    #[test]
    fn exchange_overview_parser_computes_exalted_and_chaos_values() {
        let payload: ExchangeOverviewPayload = serde_json::from_str(
            r#"{
                "core": {
                    "primary": "divine",
                    "secondary": "exalted",
                    "rates": { "exalted": 60.0, "chaos": 18.0 },
                    "items": []
                },
                "lines": [
                    {
                        "id": "ahns-citadel",
                        "primaryValue": 2.5,
                        "volumePrimaryValue": 32.67,
                        "sparkline": { "totalChange": -6.12 }
                    }
                ],
                "items": [
                    { "id": "ahns-citadel", "name": "Ahn's Citadel", "category": "LineageSupportGems" }
                ]
            }"#,
        )
        .expect("parse exchange");

        let mut map = BTreeMap::new();
        map.insert("LineageSupportGems".to_string(), payload);
        map.insert("UniqueArmour".to_string(), ExchangeOverviewPayload::default());

        let econ = parse_exchange_overviews(&map, Some("Ahn's Citadel"), None, "test");
        assert_eq!(econ.matched_items.len(), 1);
        assert_eq!(econ.matched_items[0].name, "Ahn's Citadel");
        assert_eq!(econ.matched_items[0].exalted_value, Some(150.0));
        assert_eq!(econ.matched_items[0].chaos_value, Some(45.0));
        assert_eq!(econ.unique_pricing_status, "unpopulated_on_poe2_exchange");
    }
}
