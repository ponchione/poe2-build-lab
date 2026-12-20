# 13 Headline output for `supports`, `sensitivity`, `optimize`, `solve_tree`, `query` and `synergy`

- Status: proposed, not started. Line references are at `60d5498`. Specs 01, 02, 03 and 07 move some of these lines before this spec is built, so re-check each one. Measurements used `target/release/poe2lab` built at 06:15 ET on 2026-12-20 (after `c75038b`, before `5c5ed08`) and, for `sensitivity`, `target/debug/poe2lab` built at 07:28 ET (includes `5c5ed08`).
- Depends on: 02 (`ReportDetail`, `p_detail()`, `src/mcp/schema.rs`, `AuditReport::headline`, `AuditHeadlineReport`, `PointsHeadline` and the CLI `--detail` flag), 03 (`provenance` on `OptimizeReport` and `SolveTreeReport`, `ReasonKind`, `plan_why_map`, `provenance_path_for`), 07 (`SensitivityServiceReport.next_upgrades`, `NextUpgrade`, and the `unique` and `corrupted` slot notes). Build this spec after all three land.
- Files touched: `src/pob/headline.rs`, `src/guardrails/headline.rs`, `src/guardrails/mod.rs`, `src/optimizer/headline.rs` (new), `src/optimizer/tree_headline.rs` (new), `src/optimizer/mod.rs`, `src/db/query_types.rs`, `src/db/mod.rs`, `src/synergy/types.rs`, `src/synergy/mod.rs`, `src/mcp/ranking.rs` (new, moved out of `tools.rs`), `src/mcp/tools.rs`, `src/mcp/schema.rs`, `src/mcp/mod.rs`, `src/cli/ranking.rs` (new, moved out of `optimize.rs`), `src/cli/optimize.rs`, `src/cli/mod.rs`, `src/cli/query.rs`, `src/cli/synergy.rs`, `tests/mcp_tests.rs`, `docs/architecture/ratchets.yaml` (tighten only).
- Parallel with: 04, 05, 08, 09. Spec 01 also edits `src/mcp/tools.rs` and `tests/mcp_tests.rs`, so build 01 and this spec one after the other. If 04 or 05 lands after this spec and adds report fields, those fields go to the full report only. Build 06 whenever it is scheduled; it changes no code here.

## Goal

An LLM driving the engine gets 2 to 10 KB of structured JSON back from a default MCP `supports`, `sensitivity`, `optimize`, `solve_tree`, `query` or `synergy` call instead of 14 to 88 KB (35 to 230 KB on the wire), and that answer holds what it acts on: which support gems to socket and what they cost, the next gear change per slot, whether an optimized tree passes and why each passive was picked, and catalogue hits with the lines PoB2 does not parse. `detail: "full"` returns today's reports unchanged.

## Evidence

All measurements ran over MCP stdio against a scratch workspace whose `builds/` holds copies of `builds/deadeye-dogfood/`, so no tool could write to the owner's characters. Other agents' cargo builds were running on the same machine (load average 4.5 to 7.5 on 24 cores), so wall times are inflated. Reproduce the wire sizes (one output line per response, in characters) with:

```bash
R=/tmp/s13/root; mkdir -p $R/builds && cd $R
for p in vendor lua web data profiles overlays .runtime vendor.lock Cargo.toml tests; do ln -s /home/mitch/source/poe2-build-lab/$p $p; done
cp -r /home/mitch/source/poe2-build-lab/builds/deadeye-dogfood /home/mitch/source/poe2-build-lab/builds/.active builds/
S=$R/builds/deadeye-dogfood/spec.toml
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"m","version":"0"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"supports\",\"arguments\":{\"spec\":\"$S\"}}}" \
  "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"sensitivity\",\"arguments\":{\"spec\":\"$S\"}}}" \
  '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"query","arguments":{"text":"Fireball"}}}' \
  '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"synergy","arguments":{}}}' \
  | /home/mitch/source/poe2-build-lab/target/release/poe2lab --root $R --app-log-file off mcp 2>/dev/null | awk '{print NR, length($0)}'
```

Text and `structuredContent` sizes (bytes) came from a small Python client that parsed each response. The shadow fixture is `tests/fixtures/regress/shadow_infiltrator_endgame.toml`; "parity options" are the `optimize` arguments of `tests/mcp_tests.rs:937-950`.

| Call | Time | `content[0].text` (pretty) | `structuredContent` (compact) | Wire |
|---|---|---|---|---|
| `supports`, deadeye `spec.toml` copy (act6) | 2.28 s, first call | 58,692 | 37,822 | 103,226 |
| `supports`, deadeye `live.toml` copy (act1) | 0.57 s | 58,447 | 37,433 | 102,630 |
| `supports`, shadow fixture | 1.32 s | 58,296 | 37,540 | 102,506 |
| `sensitivity`, release binary (no slots), spec copy | 0.34 s | 62,968 | 38,986 | 109,634 |
| `sensitivity`, debug binary (with `5c5ed08` slots), live copy | 2.11 s | 94,577 | 57,280 | 162,884 |
| `sensitivity`, debug binary, spec copy | 1.20 s | 95,680 | 58,057 | 164,844 |
| `sensitivity`, debug binary, shadow fixture | 2.54 s | 88,499 | 54,082 | 152,850 |
| `optimize`, deadeye spec copy, defaults | 35.5 s | 130,236 | 79,629 | 222,241 |
| `optimize`, shadow fixture, parity options | 3.1 s | 126,301 | 84,217 | 222,557 |
| `solve_tree`, deadeye spec copy, defaults | 30.5 s | 71,802 | 43,831 | 122,307 |
| `solve_tree`, deadeye spec copy, `backbone_only` | 0.26 s | 13,476 | 9,038 | 24,049 |
| `query` `"poison"` (20 hits) | 3 ms | 34,143 | 23,039 | 60,931 |
| `query` `"Fireball"` (7 hits) | 2 ms | 71,880 | 48,432 | 127,354 |
| `query` `"bow"`, kind `support` | 1 ms | 19,093 | 14,141 | 35,045 |
| `synergy`, no mechanic (20 pairs) | 56 ms | 65,243 | 44,806 | 117,504 |
| `synergy` `poison` (20 pairs) | 2 ms | 58,915 | 39,832 | 105,405 |
| `synergy` `bleed`, limit 5 | 6 ms | 31,539 | 21,971 | 57,098 |

Where the bytes go (compact JSON of each key):

- `supports`: `rankings` 36,733 of 37,822 B. Each of the 25 rows carries 13 `MetricDelta` objects (`base`, `candidate`, `delta`, `pct`), most of them all zeros.
- `sensitivity` (debug): `probes` 35,819 B (23 probes with 16 `MetricDelta` objects each), `slots` 18,071 B, `top_offence_weights` plus `top_defence_weights` 2,535 B.
- `optimize`: `greedy_fill` 25,239 B (`steps` 16,562, a full spec copy 6,294), `final_audit` 15,286, `anoint` 9,887, `weapon_set_split` 9,023 (another spec copy), `attributes` 8,577 (another), `spec` 6,294. Four copies of the same `BuildSpec` take 25 KB.
- `solve_tree`: `greedy_fill` 25,236 B, `attributes` 8,574, `spec` 6,291.
- `query`: per hit, `metadata` (7,409 B over 20 hits), `coverage_lines` (5,098 B, the same lines as `stats` with a status each) and `stats` (5,066 B). One unique, Prism of Belief, is 42,925 B on its own: 14,716 B of stat lines and 22,716 B of coverage lines.
- `synergy`: `pairs` 33,041 B (1.65 KB per pair: two full entities with matched lines, tags and role reasons), `mechanics` 9,057 B, `filtered_unverified` 2,106 B. With a mechanic, `enablers` and `payoffs` add about 10 KB more.

The other tools stay under 10 KB of compact JSON in normal use, so this spec leaves them alone:

| Call | Text | Compact | Why it stays |
|---|---|---|---|
| `node` 46224 | 1,864 | 1,450 | small |
| `radar`, offline | 1,236 | 929 | small |
| `character_show` | 1,135 | 953 | small |
| `death_log` | 1,907 | 1,540 | small |
| `item_eval`, live copy, a ring | 11,549 | 5,932 | the two per-weapon-set delta blocks are the answer |
| `snapshot_diff`, default (live act1 against the act6 plan) | 16,513 | 10,440 | worst case (75 changed passives); the bulk is the diff itself (`passives` 4,638 B of id and name pairs), so a headline would drop only `upstream` and `alloc_mode: 0` |
| `export` | 5,868 | 5,236 | small |
| `check_tree` | 1,279 | 1,055 | small |
| `doctor` | 2,799 | 2,227 | small |
| `character_list` | 921 | 687 | small |

A Python prototype of the headline shapes in Design, built from the measured full reports, gave these sizes (compact / pretty bytes). The sensitivity prototype reuses spec 07's `NextUpgrade` shape filled with each slot's current top affix, because spec 07 is not built yet. The optimize `why` strings follow spec 03's templates, with terms computed from consecutive greedy step metrics.

| Report | Full compact | Headline compact / pretty |
|---|---|---|
| `supports`, deadeye spec / live / shadow (10 rows) | 37,822 / 37,433 / 37,540 | 2,797 / 1,897 / 2,251 compact; 3,552 / 2,720 / 2,998 pretty |
| `sensitivity`, live / spec / shadow | 57,280 / 58,057 / 54,082 | 3,134 / 3,221 / 3,253 compact; about 4,600 pretty |
| `optimize`, deadeye, passed, 12 picks | 79,629 | 3,317 / 4,407 |
| `optimize`, shadow, parity options, failed with 21 error findings | 84,217 | 6,190 / 7,957 |
| `solve_tree`, deadeye | 43,831 | about 1,700 / 2,300 |
| `query` `"poison"` / `"bow"` support / `"Fireball"` | 23,039 / 14,141 / 48,432 | 8,909 / 8,137 / 2,262 compact |
| `synergy` default / `poison` / `bleed` limit 5 | 44,806 / 39,832 / 21,971 | 9,740 / 8,370 / 2,736 compact |

As in spec 02, both halves of a tool result must shrink: Claude Code reads only `structuredContent`, OpenCode only the text (from client documentation, not verified locally).

## Current behavior

- MCP argument structs in `src/mcp/tools.rs`: `QueryToolArgs` `:152-164`, the shared solver fields of `define_solver_args!` `:111-143`, `SolveTreeToolArgs` `:271-275`, `OptimizeToolArgs` `:277-289`, `SupportsToolArgs` `:291-314` (`top` defaults to 25), `SensitivityToolArgs` `:315-328`, `SynergyToolArgs` `:330-339`. Definitions: `common_solver_props` `:516-593`, `query` `:608-621`, `solve_tree` `:766-783`, `optimize` `:784-830`, `supports` `:831-880`, `sensitivity` `:881-909`, `synergy` `:910-924`. Dispatch arms: `query` `:1033-1047`, `solve_tree` `:1211-1227`, `optimize` `:1228-1244`, `supports` `:1245-1263`, `sensitivity` `:1264-1277`, `synergy` `:1278-1291`. Executors: `execute_solve_tree` `:1426-1459`, `execute_optimize` `:1461-1505`, `execute_supports` `:1507-1552`, `execute_sensitivity` `:1554-1589`. Every arm ends in `exec_json` (`src/mcp/validation.rs:69-74`), which writes pretty JSON to the text block and the same value to `structuredContent`.
- Reports: `SupportsServiceReport` (`src/optimizer/types.rs:357-367`) flattens `SupportRankReport` (`src/optimizer/supports.rs:191-219`), whose `rankings` are `SupportEvaluation` rows (`:144-189`). `SensitivityServiceReport` (`src/optimizer/types.rs:370-383`) flattens `SensitivityReport` (`src/optimizer/sensitivity.rs:138-155`) and adds `slots`; `RankedStatWeight` is at `src/optimizer/sensitivity.rs:127-135`. `OptimizeReport` is at `src/optimizer/types.rs:309-354` and `SolveTreeReport` at `:213-243`. `ObjectiveMetrics` is at `src/optimizer/objective.rs:20-44`; `AnointReport` and `AnointRecommendation` are at `src/optimizer/anoint.rs:143-157` and `:97-123`. `QueryResponse` and `QueryHit` are at `src/db/query_types.rs:100-126`. `SynergyEntity`, `SynergyPair`, `FilteredUnverifiedSummary` and `SynergyReport` are at `src/synergy/types.rs:45-67`, `:70-87`, `:102-112` and `:129-154`.
- Nothing in the repo reads MCP output of these tools except `tests/mcp_tests.rs`. The UI calls the library directly (`sensitivity` through `src/ui/api_preview.rs:374-399`). `scripts/promises.sh:100-101` runs the MCP parity test.
- MCP tests that read full fields: the parity tests compare MCP `query` (`tests/mcp_tests.rs:449-457`), `synergy` (`:483-485`), `sensitivity` (`:760-775`), `supports` (`:777-806`), `solve_tree` (`:894-920`) and `optimize` (`:937-978`) with CLI `--json`. `:922-934` reads `tree_legality.legal` from a default `solve_tree` call. `:993-1009` reads `skipped_errors` and `group_index` from a default `supports` call. `:1051` and `:1132` check only `isError`.
- CLI: `SupportsArgs` and `SensitivityArgs` live in `src/cli/optimize.rs:178-266` next to `OptimizeArgs` (`:135-176`), with runners at `:365-422` and pretty printers at `:680-792`; `fmt_delta_pct` (`:794-802`) serves `print_optimize_pretty` (`:603`) and `print_supports_pretty` (`:744-745`). `QueryArgs` is at `src/cli/query.rs:11-36` and `run_query` at `:53-68`; `SynergyArgs` is at `src/cli/synergy.rs:12-34` and `run_synergy` at `:75-93`. Output goes through `emit` and `emit_status` (`src/cli/mod.rs:254-279`).
- Ratchets (`docs/architecture/ratchets.yaml`): `src/cli/optimize.rs` 802 of 802 lines and `src/mcp/tools.rs` 1675 of 1675 at `60d5498`; specs 01 and 02 lower the `tools.rs` cap and leave no slack. Every other file is capped at 450 (`src/db/query_types.rs` 245, `src/synergy/types.rs` 195, `src/optimizer/mod.rs` 71, `src/cli/query.rs` 264, `src/cli/synergy.rs` 319). Layers (`scripts/archcheck.py:38-60`): `pob` and `db` L1, `guardrails` and `synergy` L2, `optimizer` L3, `mcp` and `cli` L4; imports within one layer are allowed.

## Design

### Decisions

- Parameter and default: the same `detail: "headline" | "full"` as spec 02, on `supports`, `sensitivity`, `optimize`, `solve_tree`, `query` and `synergy`, defaulting to `"headline"` over MCP for the reason spec 02 gives: MCP callers are LLM sessions that read the tool descriptions each session, plus this repo's tests, which this spec migrates. No program reads these tools' MCP output (Current behavior). CLI `--json` keeps the full report and gains `--detail headline|full` (default `full`), so the cli-mcp parity invariant stays checkable for both shapes.
- Projection only: each headline is built from the report the tool already computed, with no extra engine call, so every number equals the full report's (after the stated rounding) and timings do not change.
- Reuse finished summaries instead of inventing new ones: the sensitivity headline is spec 07's `next_upgrades` list unchanged plus the first 5 entries of the existing `top_offence_weights` and `top_defence_weights`; the optimize headline embeds spec 02's `AuditHeadlineReport` for the final Tier C audit and spec 03's `why` strings for its picks.
- Never hide what ADR-0004 says to show: every supports row keeps its coverage status, unparsed lines, conditional flag and conditional lines when they apply; every query hit keeps up to 4 lines PoB2 does not fully parse; the optimize headline keeps every error and warning finding of the final audit with its full message.
- Fixed caps where one entry can explode: supports rows stop at 10 (`more_rankings` counts the rest of `top`), query hits keep the first 6 stat lines (`more_stats` counts the rest), because one unique (Prism of Belief) carries 43 KB of lines. `limit` and `top` keep their meaning and defaults.
- `solve_tree` is included although the README follow-up names only `supports`, `sensitivity` and `optimize`: it measured 44 KB, it carries the same stage reports as `optimize`, and spec 03 adds provenance to it too, so it reuses the optimize headline types.

### Shared helpers (`src/pob/headline.rs`, created by spec 02)

```rust
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum Detailed<F, H> {
    Full(F),
    Headline(H),
}

impl ReportDetail {
    pub fn apply<F, H>(self, full: F, headline: impl FnOnce(&F) -> H) -> Detailed<F, H>;
}

pub fn round_to(v: f64, places: i32) -> f64;
```

`apply` returns `Detailed::Full(full)` for `Full` and `Detailed::Headline(headline(&full))` for `Headline`. `round_to` rounds half away from zero to `places` decimals and returns `0.0` for a result of `-0.0` (PoB2 deltas such as `spirit_cost_delta` serialize as `-0.0` today). Every rounding rule below uses it. If spec 02 landed `match a.detail { ... }` arms for `eval` and `audit`, migrate both to `apply` in this change, so one path serves all eight tools (ADR-0007).

`src/guardrails/headline.rs` (spec 02) gains `impl PointsHeadline { pub fn from_budget(b: &PointBudgetSummary) -> Self }`, which `AuditReport::headline` then uses, and `src/guardrails/mod.rs` re-exports `PointsHeadline` next to `AuditHeadlineReport`.

### `supports` (`src/optimizer/headline.rs`, new, L3)

```rust
pub const HEADLINE_SUPPORT_ROWS: usize = 10;

#[derive(Debug, Clone, Serialize)]
pub struct SupportsHeadlineReport {
    pub detail: ReportDetail,
    pub input: String,
    pub milestone: String,
    pub group_index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replace_gem_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stat_set: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub available_stat_sets: Vec<SkillStatSetInfo>,
    pub weapon_set: u8,
    pub metric: SupportRankMetric,
    pub baseline: SupportsBaseline,
    pub evaluated_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped_errors: Vec<String>,
    pub rankings: Vec<SupportHeadlineRow>,
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub more_rankings: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SupportsBaseline { pub full_dps: f64, pub combined_dps: f64, pub spirit_unreserved: f64, pub mana_per_sec: f64 }

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SupportHeadlineRow {
    pub rank: usize,
    pub name: String,
    pub gem_id: String,
    pub dps_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dps_delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spirit: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mana_per_sec: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub life_per_sec: Option<f64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub req: BTreeMap<String, f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fails: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub conditional: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conditional_lines: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<CoverageOverallStatus>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unsupported_lines: Vec<String>,
}

impl SupportsServiceReport {
    pub fn headline(&self) -> SupportsHeadlineReport;
}
```

Field rules. Header fields copy the report; `stat_set` is `active_stat_set_label`; `baseline` rounds `baseline_full_dps`, `baseline_combined_dps`, `baseline_spirit_unreserved` and `baseline_mana_per_second_cost` to 1 decimal. `rankings` maps the first `HEADLINE_SUPPORT_ROWS` rows in report order, and `more_rankings` is the number of rows left. Per row: `dps_pct` is the `pct` of the `MetricDelta` named by `metric` (`combined_dps`, `full_dps`, `total_dps` or `total_dot_dps`), rounded to 2 decimals; `dps_delta` is that delta rounded to 1 decimal and is set only when `dps_pct` is `None` (zero baseline). `spirit` is `spirit_cost_delta`, `mana_per_sec` is `mana_per_second_cost.delta`, `life_per_sec` is `life_per_second_cost.delta`, each rounded to 1 decimal and set only when its magnitude is 0.05 or more. `req` holds `str`, `dex` and `int` from the `req_*` deltas, rounded to whole numbers, when non-zero. `fails` lists `"attributes"`, `"spirit"` and `"mana"` for each of `attributes_met_after`, `spirit_non_negative_after` and `mana_non_negative_after` that is false. `conditional`, `conditional_lines` and `unsupported_lines` copy the row; `coverage` is the row's `coverage_status` when it is not `Full`. Dropped: `upstream`, `worker`, `input_format`, `duration_ms`, `active_skill_ids`, `active_stat_set_index`, `total_supports_in_db`, `compatible_count`, the `skipped_*_count` fields, `baseline_*` raw values, and per row `variant_id`, `gem_families`, `tier`, the 13 `MetricDelta` objects, `str_val`, `dex_val`, `int_val` and `score`.

Example: `supports` with `{"spec": "<shadow fixture>", "group": 1}`; every value below is from the measured full report at `60d5498`, rows 5 to 10 elided here.

```json
{
  "detail": "headline",
  "input": "/home/mitch/source/poe2-build-lab/tests/fixtures/regress/shadow_infiltrator_endgame.toml",
  "milestone": "endgame",
  "group_index": 1,
  "group_label": "WS1 Fireball",
  "stat_set": "Projectile",
  "available_stat_sets": [{ "index": 1, "label": "Projectile" }, { "index": 2, "label": "Explosion" }, { "index": 3, "label": "Firebolts" }],
  "weapon_set": 1,
  "metric": "combined_dps",
  "baseline": { "full_dps": 2115.6, "combined_dps": 639.1, "spirit_unreserved": 155.0, "mana_per_sec": 140.4 },
  "evaluated_count": 225,
  "rankings": [
    { "rank": 1, "name": "Fire Penetration II", "gem_id": "Metadata/Items/Gems/SupportGemFirePenetrationTwo", "dps_pct": 97.03, "mana_per_sec": 28.7, "req": { "str": 5.0 } },
    { "rank": 2, "name": "Xoph's Pyre", "gem_id": "Metadata/Items/Gem/SupportGemXophsPyre", "dps_pct": 67.19, "mana_per_sec": 28.7, "req": { "str": 5.0 } },
    { "rank": 3, "name": "Elemental Penetration", "gem_id": "Metadata/Items/Gems/SupportGemElementalPenetration", "dps_pct": 58.22, "mana_per_sec": 28.7 },
    { "rank": 4, "name": "Extraction", "gem_id": "Metadata/Items/Gem/SupportGemExtraction", "dps_pct": 56.77, "coverage": "partial", "unsupported_lines": ["Supported Skills Sacrifice 10% of Life on use"] },
    { "rank": 8, "name": "Ambrosia II", "gem_id": "Metadata/Items/Gem/SupportGemAmbrosiaTwo", "dps_pct": 21.05, "conditional": true, "conditional_lines": ["Supports Skills you use yourself which Hit. Supported Skills consume a percentage of your maximum Mana Flask charges, Gaining a percentage of damage as extra Lightning damage per Mana Flask charge consumed."] },
    { "rank": 10, "name": "Unleash", "gem_id": "Metadata/Items/Gems/SupportGemUnleash", "dps_pct": 18.63, "mana_per_sec": 71.8, "coverage": "partial", "unsupported_lines": ["Supported Skills Repeat 1 time per Seal broken"] }
  ],
  "more_rankings": 15
}
```

Rank 4 shows why the coverage fields stay: Extraction's 56.77% comes with a life cost PoB2 does not model.

### `sensitivity` (`src/optimizer/headline.rs`)

```rust
pub const HEADLINE_STAT_WEIGHTS: usize = 5;

#[derive(Debug, Clone, Serialize)]
pub struct SensitivityHeadlineReport {
    pub detail: ReportDetail,
    pub input: String,
    pub milestone: String,
    pub weapon_set: u8,
    pub main_socket_group: usize,
    pub use_full_dps: bool,
    pub baseline: SensitivityBaseline,
    pub next_upgrades: Vec<NextUpgrade>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub slot_notes: Vec<SlotNote>,
    pub top_offence: Vec<RankedStatWeight>,
    pub top_defence: Vec<RankedStatWeight>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unparsed_probes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SensitivityBaseline { pub dps: f64, pub total_ehp: f64, pub phys_max_hit: f64 }

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SlotNote { pub slot: String, pub note: String }

impl SensitivityServiceReport {
    pub fn headline(&self) -> SensitivityHeadlineReport;
}
```

Field rules. `baseline.dps` is `baseline_full_dps` when `use_full_dps`, else `baseline_combined_dps`; all three baseline values round to 1 decimal. `next_upgrades` is spec 07's list, cloned unchanged (at most 5 entries, one per slot, best first). `slot_notes` has one entry per `slots` element that has a `note` (spec 07's `"unique"` and `"corrupted"`, and today's `"empty"` for an empty weapon slot), or `"empty"` when `equipped` is false and there is no note; slot order as in `slots`. `top_offence` and `top_defence` are the first `HEADLINE_STAT_WEIGHTS` entries of `top_offence_weights` and `top_defence_weights`, unchanged. `unparsed_probes` lists the `probe_id` of every probe with `probe_parsed_cleanly == false` (empty when `all_probes_parsed_cleanly`). Dropped: `upstream`, `worker`, `input_format`, `duration_ms`, `carrier_slot`, `carrier_was_empty`, `sort_by`, the raw `baseline_*` fields, `probes` and `slots`.

Example: `sensitivity` on a copy of `builds/deadeye-dogfood/live.toml`. Baseline and weights are measured with the debug binary; the two `next_upgrades` entries are spec 07's expected values for this file, and the list has five (spec 07 lists all five).

```json
{
  "detail": "headline",
  "input": "/tmp/s13/live.toml",
  "milestone": "act1",
  "weapon_set": 1,
  "main_socket_group": 1,
  "use_full_dps": true,
  "baseline": { "dps": 172.1, "total_ehp": 531.5, "phys_max_hit": 402.0 },
  "next_upgrades": [
    { "slot": "Weapon 1", "base": "Shortbow", "rank": 1, "group": "LocalPhysicalDamage", "mod_id": "LocalAddedPhysicalDamage2", "is_prefix": true, "tier_level": 8, "lines": ["Adds 6 to 11 Physical Damage"], "dps_gain_pct": 32.723, "ehp_gain_pct": 0.0, "score": 32.723, "action": "upgrade", "replaces": [{ "lines": ["Adds 1 to 4 Physical Damage"], "worth": 10.275 }] },
    { "slot": "Gloves", "base": "Torn Gloves", "rank": 1, "group": "PhysicalDamage", "mod_id": "AddedPhysicalDamage2", "is_prefix": true, "tier_level": 8, "lines": ["Adds 3 to 6 Physical Damage to Attacks"], "dps_gain_pct": 14.02, "ehp_gain_pct": 0.0, "score": 14.02, "action": "add" }
  ],
  "slot_notes": [{ "slot": "Amulet", "note": "unique" }],
  "top_offence": [
    { "rank": 1, "probe_id": "flat_phys_attacks_15", "label": "+10-20 Flat Physical Damage to Attacks", "mod_line": "Adds 10 to 20 Physical Damage to Attacks", "gain_pct": 46.288, "per_unit": 5.31 },
    { "rank": 2, "probe_id": "attack_damage_20", "label": "+20% Attack Damage", "mod_line": "20% increased Attack Damage", "gain_pct": 9.206, "per_unit": 0.792 }
  ],
  "top_defence": [
    { "rank": 1, "probe_id": "life_100", "label": "+100 Life", "mod_line": "+100 to maximum Life", "gain_pct": 26.539, "per_unit": 1.41 },
    { "rank": 2, "probe_id": "evasion_100", "label": "+100 Evasion", "mod_line": "+100 to Evasion Rating", "gain_pct": 23.936, "per_unit": 1.272 }
  ]
}
```

Each weight list holds 5 entries; the example shows 2.

### `optimize` and `solve_tree` (`src/optimizer/tree_headline.rs`, new, L3)

```rust
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ObjectiveHeadline {
    pub feasible: bool,
    pub full_dps: f64,
    pub clear_dps: f64,
    pub clear_dps_floor: f64,
    pub total_ehp: f64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub deficits: BTreeMap<String, f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beats_backbone: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dps_gain_vs_backbone_pct: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PickHeadline {
    pub id: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<usize>,
    #[serde(skip_serializing_if = "is_zero_u8")]
    pub weapon_set: u8,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NodeKindCounts {
    pub required: usize,
    pub quest: usize,
    pub ascendancy: usize,
    pub backbone: usize,
    pub greedy: usize,
    pub travel: usize,
    pub ws_split: usize,
    pub unexplained: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AnointHeadline {
    pub applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier_c_verified: Option<bool>,
    pub top: Vec<AnointHeadlineRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AnointHeadlineRow {
    pub rank: usize,
    pub node_id: u32,
    pub name: String,
    pub full_dps_pct: Option<f64>,
    pub total_ehp_pct: Option<f64>,
    pub recipe: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<CoverageOverallStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WeaponSetSplitHeadline { pub applied: bool, pub moves: usize, pub dps_gain_pct: f64 }

#[derive(Debug, Clone, Serialize)]
pub struct OptimizeHeadlineReport {
    pub detail: ReportDetail,
    pub passed: bool,
    pub audit_passed: bool,
    pub clear_dps_floor_met: bool,
    pub engine_unverified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aborted_reason: Option<String>,
    pub input: String,
    pub profile: String,
    pub milestone: String,
    pub seed: u64,
    pub tree_legal: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tree_violations: Vec<TreeViolation>,
    pub points: PointsHeadline,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective: Option<ObjectiveHeadline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audit: Option<AuditHeadlineReport>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub picks: Vec<PickHeadline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_kinds: Option<NodeKindCounts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anoint: Option<AnointHeadline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weapon_set_split: Option<WeaponSetSplitHeadline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written_spec_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance_file: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SolveTreeHeadlineReport {
    pub detail: ReportDetail,
    pub solved: bool,
    pub engine_unverified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aborted_reason: Option<String>,
    pub input: String,
    pub profile: String,
    pub milestone: String,
    pub seed: u64,
    pub tree_legal: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tree_violations: Vec<TreeViolation>,
    pub points: PointsHeadline,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective: Option<ObjectiveHeadline>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub picks: Vec<PickHeadline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_kinds: Option<NodeKindCounts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weapon_set_split: Option<WeaponSetSplitHeadline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written_spec_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance_file: Option<String>,
    pub duration_ms: u64,
}

impl OptimizeReport {
    pub fn headline(&self, graph: &PassiveGraph) -> OptimizeHeadlineReport;
}

impl SolveTreeReport {
    pub fn headline(&self, graph: &PassiveGraph) -> SolveTreeHeadlineReport;
}
```

Field rules, shared by both reports:

- `tree_legal` and `tree_violations` come from `tree_legality`; `points` is `PointsHeadline::from_budget(&tree_legality.budget)`.
- `ObjectiveHeadline` from an `ObjectiveMetrics` `m`: `feasible`; `full_dps` is `m.boss_full_dps`, `clear_dps` is `m.clear_primary_dps`, `clear_dps_floor` and `total_ehp` copy, all rounded to 1 decimal; `deficits` holds `resist`, `max_hit`, `recovery`, `resource` and `clear` from the matching `*_deficit` fields when above 0.0005 (rounded to 3 decimals), and `str`, `dex` and `int` from `str_deficit`, `dex_deficit` and `int_deficit` when 1 or more (rounded to whole numbers). These are the names spec 03 uses for `terms`.
- `picks` and `node_kinds` come from spec 03's `provenance` and are empty and `None` when it is `None` (aborted run). Compute `let why = plan_why_map(prov, graph, &self.spec)` once. `picks` holds every `prov.nodes` entry whose `kind` is `ReasonKind::Greedy` or `ReasonKind::WsSplit`, as `{id, name: reason.name, step: reason.step, weapon_set: reason.weapon_set, why: why[&id]}`, sorted by `step` ascending with `None` last, then by `id`. `node_kinds` counts every `prov.nodes` entry by `kind`, so its fields sum to `prov.nodes.len()`. Travel, backbone, required, quest and ascendancy nodes are counted, not listed: the LLM asks `node <id> --spec <out>` (spec 03) for any one of them.
- `provenance_file` is `provenance_path_for(Path::new(written_spec_path))` as a string, set only when `written_spec_path` and `provenance` are both `Some` (spec 03 writes the sidecar only then).
- `weapon_set_split` is `{applied, moves: moves.len(), dps_gain_pct: round_to(total_dps_gain_pct, 2)}` when the stage ran.
- `duration_ms` is `timings_ms.total_ms`.

`optimize` only: `objective` is built from `objective.final_metrics` with `beats_backbone` and `dps_gain_vs_backbone_pct` (`boss_dps_gain_pct`, rounded to 2 decimals) from `ObjectiveComparison`. `audit` is `final_audit.as_ref().map(AuditReport::headline)`, the exact shape the `audit` tool returns by default, so every non-info finding stays with its full message. `anoint` is `Some` when the anoint stage ran: `applied` is `provenance.run.anoint.is_some()` (spec 03 sets it only when `apply_top_anoint` applied a recommendation), `tier_c_verified` is `top_tier_c_verification.verified`, and `top` maps the first 3 recommendations with `full_dps_pct` and `total_ehp_pct` from the `MetricDelta` `pct` values rounded to 2 decimals and `coverage` when not `Full`. `notes` copies the report.

`solve_tree` only: `objective` is built from `attributes.final_metrics` when the attribute stage ran, else from `greedy_fill.final_metrics`, else `None` (`backbone_only`), with both backbone fields `None`.

Dropped from both: `input_format`, `upstream`, `worker`, `preflight_pass1`, `ascendancy`, `backbone`, `greedy_fill`, `attributes`, the full `weapon_set_split`, the full `anoint`, the full `final_audit`, `spec`, the full `tree_legality`, `timings_ms` apart from the total, `starter_attribute_reconciled` and the full `provenance`.

Example: `optimize` on a copy of `builds/deadeye-dogfood/spec.toml` with default options and `out`. Pass flags, points, objective, audit metrics, anoints and timing are measured at `60d5498` (seed 0). `picks` and `node_kinds` come from the Python prototype of spec 03's rules on the same run, so the `why` terms are approximate; 3 of the 12 picks are shown.

```json
{
  "detail": "headline",
  "passed": true,
  "audit_passed": true,
  "clear_dps_floor_met": true,
  "engine_unverified": false,
  "input": "/tmp/s13/spec.toml",
  "profile": "balanced",
  "milestone": "act6",
  "seed": 0,
  "tree_legal": true,
  "points": { "used": 85, "cap": 85, "ascendancy_used": 4, "ascendancy_cap": 4 },
  "objective": { "feasible": true, "full_dps": 8267.3, "clear_dps": 8267.3, "clear_dps_floor": 0.0, "total_ehp": 7458.2, "beats_backbone": true, "dps_gain_vs_backbone_pct": 108.2 },
  "audit": {
    "detail": "headline", "passed": true, "engine_unverified": false, "input": "/tmp/s13/spec.toml", "profile": "balanced", "milestone": "act6", "tree_legal": true,
    "points": { "used": 85, "cap": 85, "ascendancy_used": 4, "ascendancy_cap": 4 },
    "passes": { "coverage": true, "config": true, "starter_gear": true, "survivability": true, "resources": true, "playability": true },
    "findings": [], "info_findings": 1,
    "headline_metrics": { "full_dps": 8267.2855307658, "combined_dps": 8267.2855307658, "total_dps": 8267.2855307658, "total_dot_dps": 0.0, "total_ehp": 7458.1752390936, "life": 1764.0, "energy_shield": 962.0, "phys_max_hit": 2726.0, "fire_max_hit": 10904.0, "cold_max_hit": 9400.0, "lightning_max_hit": 10485.0, "chaos_max_hit": 2954.0, "spirit_unreserved": 10.0, "mana_unreserved": 547.0 }
  },
  "picks": [
    { "id": 2254, "name": "Pure Energy", "step": 2, "why": "Greedy step 2, guardrail pick: barrier -0.076/pt (Str short -15, Dex short -5, Int short -12, max hit -0.137, resource -0.32); +0 DPS/pt, +50 EHP/pt; 6 pts" },
    { "id": 4914, "name": "Deep Chalice", "step": 6, "why": "Greedy step 6, guardrail pick: barrier -0.018/pt (resist -0.2); +0 DPS/pt, +40 EHP/pt; 11 pts" },
    { "id": 46296, "name": "Short Shot", "step": 15, "why": "Greedy step 15, DPS pick: +223 DPS/pt, +0 EHP/pt; 3 pts" }
  ],
  "node_kinds": { "required": 19, "quest": 3, "ascendancy": 4, "backbone": 0, "greedy": 12, "travel": 54, "ws_split": 0, "unexplained": 0 },
  "anoint": {
    "applied": false,
    "tier_c_verified": true,
    "top": [
      { "rank": 1, "node_id": 53150, "name": "Honed Blade", "full_dps_pct": 10.98, "total_ehp_pct": 0.0, "recipe": ["DilutedLiquidGuilt", "LiquidDisgust", "DilutedLiquidIre"] },
      { "rank": 2, "node_id": 29306, "name": "Chakra of Thought", "full_dps_pct": 9.2, "total_ehp_pct": 6.0, "recipe": ["ConcentratedLiquidFear", "LiquidDisgust", "DilutedLiquidGuilt"] },
      { "rank": 3, "node_id": 64240, "name": "Battle Fever", "full_dps_pct": 8.09, "total_ehp_pct": 0.0, "recipe": ["LiquidDisgust", "DilutedLiquidGuilt", "ConcentratedLiquidIsolation"] }
    ]
  },
  "weapon_set_split": { "applied": false, "moves": 0, "dps_gain_pct": 0.0 },
  "written_spec_path": "/tmp/s13/opt.toml",
  "provenance_file": "/tmp/s13/opt.provenance.json",
  "notes": ["jointly reconciled generic attribute assignments so both starter gear (Pass 3) and target gear satisfy requirements"],
  "duration_ms": 35074
}
```

On the shadow fixture with the parity options the run fails: `passed` and `audit.passed` are false, `engine_unverified` is true, and `audit.findings` holds 21 error and warning findings (4,032 B), so the headline grows to about 6.2 KB. That is the intended trade: the findings are what the LLM fixes next.

### `query` (`src/db/query_types.rs`, L1)

```rust
pub const HEADLINE_STAT_LINES: usize = 6;
pub const HEADLINE_UNCOVERED_LINES: usize = 4;

#[derive(Debug, Clone, Serialize)]
pub struct QueryHeadlineReport {
    pub detail: ReportDetail,
    pub query: String,
    pub kind: Option<String>,
    pub scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    pub limit: usize,
    pub total_returned: usize,
    pub hits: Vec<QueryHeadlineHit>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QueryHeadlineHit {
    pub kind: String,
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub scope: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    pub coverage: CoverageOverallStatus,
    pub stats: Vec<String>,
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub more_stats: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub uncovered: Vec<String>,
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub more_uncovered: usize,
}

impl QueryResponse {
    pub fn headline(&self) -> QueryHeadlineReport;
}
```

Field rules: hits keep report order. `stats` is the first `HEADLINE_STAT_LINES` stat lines and `more_stats` the count left. `uncovered` is the `line` of the first `HEADLINE_UNCOVERED_LINES` `coverage_lines` whose status is not full, and `more_uncovered` the count left. Dropped: `fts_expr`, and per hit `score`, `coverage_counts`, `coverage_lines` and `metadata` (gem requirements, skill types, anoint recipes, `node_id`, which for passives equals `id`). Measured: `"Fireball"` goes from 48,432 B to 2,262 B; `"poison"` from 23,039 B to 8,909 B.

### `synergy` (`src/synergy/types.rs`, L2)

```rust
#[derive(Debug, Clone, Serialize)]
pub struct SynergyHeadlineReport {
    pub detail: ReportDetail,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mechanic_query: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_saved_query: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    pub include_unverified: bool,
    pub limit: usize,
    pub total_pairs_found: usize,
    pub total_returned: usize,
    pub pairs: Vec<SynergyPairHeadline>,
    pub filtered_unverified: usize,
    pub available_saved_mechanics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SynergyPairHeadline {
    pub rank: usize,
    pub mechanic: String,
    pub score: f64,
    pub verified: bool,
    pub enabler: SynergyEntityRef,
    pub payoff: SynergyEntityRef,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direct_support_compatible: Option<bool>,
    pub rationale: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage_warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SynergyEntityRef { pub kind: String, pub id: String, pub name: String }

impl SynergyReport {
    pub fn headline(&self) -> SynergyHeadlineReport;
}
```

Field rules: pairs keep report order and copy the named fields; `filtered_unverified` is `filtered_unverified.total_filtered`. Dropped: `fts_expr`, `verified_returned`, `unverified_returned`, `mechanics`, `enablers`, `payoffs`, the filtered `by_kind` and `sample_excluded`, and per pair `shared_tags` and `shared_terms` (the rationale names them) and each entity's coverage counts, tags, matched lines and role reasons. Example pair, measured on `{"mechanic": "bleed", "limit": 5}`: `{"rank": 1, "mechanic": "bleed", "score": 27.4, "verified": true, "enabler": {"kind": "gem", "id": "Metadata/Items/Gem/SkillGemBoneBlast", "name": "Bone Blast"}, "payoff": {"kind": "support", "id": "Metadata/Items/Gem/SupportGemAdmixture", "name": "Admixture"}, "direct_support_compatible": true, "rationale": "Bone Blast [gem] enables bleed -> Admixture [support] pays it off; direct support-gem compatible; shared tags: physical; shared mechanics: bleeding, physical"}`.

### Size budgets

The behavioral test enforces these on compact `structuredContent`; the pretty text is about 1.3 times larger and the wire line about 1.1 times the text plus the compact copy.

| Tool | Budget | Measured or prototyped |
|---|---|---|
| `supports` | under 4 KB | 1.9 to 2.8 KB |
| `sensitivity` | under 4 KB | 3.1 to 3.3 KB |
| `optimize` | under 10 KB for the shadow parity run; about 3.3 KB for a passing 85-point plan | 3.3 / 6.2 KB |
| `solve_tree` | under 4 KB | about 1.7 KB |
| `query` | under 4 KB for `"Fireball"`; about 450 B per hit in general | 2.3 KB; 8.9 KB at 20 hits |
| `synergy` | under 4 KB at limit 5; about 490 B per pair in general | 2.7 KB; 9.7 KB at 20 pairs |

### MCP changes

- Arguments: add `detail: ReportDetail` to `SupportsToolArgs`, `SensitivityToolArgs` and `SynergyToolArgs` (they already use struct-level `#[serde(default)]`), to `QueryToolArgs` with a field-level `#[serde(default)]`, and to the shared fields inside `define_solver_args!`, which covers `SolveTreeToolArgs` and `OptimizeToolArgs`. A missing `detail` means `Headline`.
- Schema: add `p_detail()` to the `supports`, `sensitivity`, `query` and `synergy` definitions and to `common_solver_props`. Change the `p_detail()` description to "headline (default): the key numbers and top entries only. full: the complete report." Spec 02's "about 1 KB" is wrong for these tools; `eval` and `audit` pick up the new text too.
- Descriptions (the LLM reads these; keep them):
  - `supports`: "Rank PoB2-compatible support gems for a socket group via Tier B mutations. Returns a headline by default: baseline DPS, then the first 10 rankings with DPS %, Spirit and mana-per-second cost, attribute requirement changes, failed budgets, and conditional or unparsed lines. Pass detail=full for every field of all `top` rankings."
  - `sensitivity`: "Rank gear stat weights and per-slot affix upgrades with Tier A PoB2 deltas. Returns a headline by default: the best next upgrade per slot, empty or locked slots, and the top 5 offence and defence stat weights. Pass detail=full for every probe and every ranked slot affix."
  - `optimize`: "Run the full M5 optimization pipeline (Stages 1-6 + Tier C 6-pass audit). Returns a headline by default: pass/fail, points, objective, the final audit's pass flags and findings, each greedy pick with why it was taken, and the top anoints. Pass detail=full for every stage report and the optimized spec." Keep the sentence spec 03 appends about `<out>.provenance.json`.
  - `solve_tree`: "Solve a legal PoE 2 v1.0 passive tree using the persistent PoB2 worker. Returns a headline by default: points, objective, and each greedy pick with why it was taken. Pass detail=full for every stage report and the solved spec." Keep spec 03's sentence.
  - `query`: "Search the local PoE 2 v1.0 SQLite + FTS5 mechanics index with PoB2 parse-coverage metadata. Returns a headline by default: kind, id, name, tags, coverage, the first 6 stat lines and up to 4 lines PoB2 does not fully parse. Pass detail=full for metadata and every coverage line."
  - `synergy`: "Run saved SQLite/FTS5 synergy queries pairing enablers and payoffs (full coverage default). Returns a headline by default: ranked pairs with ids, names and rationale. Pass detail=full for matched lines, tags, the enabler and payoff lists and per-mechanic counts."
- Dispatch: read `let detail = a.detail;` before `a` is moved, then wrap the existing result: `exec_json(<result>.map(|r| detail.apply(r, SupportsServiceReport::headline)))`, and the same with `SensitivityServiceReport::headline`, `QueryResponse::headline` and `SynergyReport::headline`. `optimize` and `solve_tree` need the graph, which `AuditResources` holds (`src/guardrails/mod.rs:100-108`, `Copy`): inside the existing `with_audit_resources` closure take `let graph = res.graph;`, call the pipeline as today, and return `.map(|r| detail.apply(r, |r| r.headline(graph)))`. `execute_optimize` and `execute_solve_tree` then return `Result<Detailed<OptimizeReport, OptimizeHeadlineReport>>` and `Result<Detailed<SolveTreeReport, SolveTreeHeadlineReport>>`. Engine errors still go through `exec_json` unchanged.

### CLI changes

`OptimizeArgs` and `SolveTreeArgs` (through their shared `CommonTreeOptArgs`, `src/cli/optimize.rs:34-104`), `SupportsArgs`, `SensitivityArgs`, `QueryArgs` and `SynergyArgs` gain spec 02's flag:

```rust
/// JSON detail level for --json: full report (default) or the MCP headline
#[arg(long, value_enum, default_value_t = ReportDetail::Full)]
pub detail: ReportDetail,
```

In each runner, when `json_output` and `detail == ReportDetail::Headline`, emit the headline instead of the report: `report.headline()` for supports, sensitivity, query and synergy, and `report.headline(&graph)` for optimize and solve-tree with `let graph = PassiveGraph::load_cached_from_workspace(paths)?;`. Exit codes do not change (`optimize` still exits non-zero when `report.passed` is false). `--detail` changes only `--json` output; the pretty printers stay as they are.

### Edge cases

- Aborted runs: `optimize` or `solve_tree` that stop on `engine_unverified` without `allow_unverified` have `aborted_reason` set and no audit, objective or provenance, so the headline carries the flags, `aborted_reason`, `points` and `duration_ms` only.
- Fewer than 10 supports rankings: all rows, `more_rankings` omitted. `top: 0` (all): 10 rows and `more_rankings` for the rest.
- A ranking metric with a zero baseline (for example `total_dot_dps` on a hit build): `dps_pct` is null and `dps_delta` carries the absolute change.
- `sensitivity` on a build with no enabled skill group ranks on EHP only (`5c5ed08`); the headline copies whatever the report holds.
- `query` with no hits returns `hits: []`; `synergy` with `include_unverified: true` keeps each pair's `coverage_warning`.
- `input` is echoed as the full report does. For an inline share code or XML input that repeats the whole input, as spec 02's headlines do; not measured.

## Out of scope

- `snapshot_diff`, `item_eval` and the other tools under 10 KB (Evidence).
- Changing the `top` default of `supports` or the `limit` default of `query` and `synergy` (see Open questions).
- Removing the four `BuildSpec` copies from the full `OptimizeReport` (spec 03's open question).
- Pretty CLI output, the UI, `web/`, and the text block format (spec 02 keeps pretty text for CLI parity).

## Build steps

1. Make room in `src/mcp/tools.rs`: move `SupportsToolArgs`, `SensitivityToolArgs`, `execute_supports` and `execute_sensitivity` into a new `src/mcp/ranking.rs` with `pub(super)` visibility (make `def_usize` and `def_true` `pub(super)`), mount it in `src/mcp/mod.rs`, and import the items in `tools.rs`. Compare `tools/list` bytes before and after with the `printf` pipe from Evidence (send `{"jsonrpc":"2.0","id":2,"method":"tools/list"}`); they must not change. Run `make tighten-ratchets`.
2. Make room in `src/cli/optimize.rs`: move `SupportsArgs`, `SensitivityArgs`, `run_supports_cli`, `run_sensitivity_cli`, `print_supports_pretty` and `print_sensitivity_pretty` (`:178-266`, `:365-422`, `:680-792`) into a new `src/cli/ranking.rs`; make `fmt_delta_pct` `pub(super)` and import it there; point `Commands::Supports` and `Commands::Sensitivity` and their `execute` arms (`src/cli/mod.rs:122-124`, `:162-163`) at `ranking::`. `poe2lab supports --help` and `sensitivity --help` must not change. Run `make tighten-ratchets` (`optimize.rs` drops to about 530 lines).
3. `src/pob/headline.rs`: add `Detailed`, `ReportDetail::apply` and `round_to`; migrate spec 02's `eval` and `audit` arms to `apply` if they use a `match`. `src/guardrails/headline.rs` and `src/guardrails/mod.rs`: `PointsHeadline::from_budget` and its re-export.
4. `src/optimizer/headline.rs` (supports and sensitivity) and `src/optimizer/tree_headline.rs` (optimize and solve-tree), each under 450 lines, with `///` doc comments on public items and no inline comments (ADR-0005). Mount both in `src/optimizer/mod.rs` and re-export the public types.
5. `src/db/query_types.rs` with a re-export in `src/db/mod.rs`; `src/synergy/types.rs` with a re-export in `src/synergy/mod.rs`.
6. MCP: arguments, `p_detail()` text and props, descriptions, dispatch.
7. CLI: the `detail` arguments and the six runners.
8. Migrate the tests. In `mcp_non_pob_tools_match_cli_json` add `"detail": "full"` to the `query` call (`tests/mcp_tests.rs:449-453`) and the `synergy` call (`:483`), then add one headline pair each: MCP `query` `{"text": "Fireball", "kind": "gem", "limit": 5}` against `run_cli_json(&["query", "Fireball", "--kind", "gem", "--limit", "5", "--detail", "headline"], false)`, and MCP `synergy` `{"mechanic": "bleed", "limit": 5}` against `run_cli_json(&["synergy", "--mechanic", "bleed", "--limit", "5", "--detail", "headline"], false)`. In `mcp_pob_tools_match_cli_json_and_reuse_single_supervisor` add `"detail": "full"` to the `sensitivity` (`:761-764`), `supports` (`:780-787`), `solve_tree` (`:894-902` and `:922-932`) and `optimize` (`:937-950`) calls, and add one headline pair per tool with the same arguments plus `--detail headline` on the CLI side, stripping `duration_ms` from both sides of the optimize and solve-tree pairs. `:993-1009` reads `skipped_errors` and `group_index`, which the headline keeps, so it needs no change.
9. Add the behavioral test below, then `scripts/strip-comments.py check HEAD`, `make tighten-ratchets` and the gates.

## Verification

### Behavioral test

Add `mcp_ranking_tree_and_catalogue_tools_default_to_headline` to `tests/mcp_tests.rs`, built like `mcp_pob_tools_match_cli_json_and_reuse_single_supervisor` (`:679`) with `StdioMcpClient` and `call_tool_json` (`:117-157`), which already fails when `content[0].text` and `structuredContent` differ. Let `size(v) = serde_json::to_vec(&v).unwrap().len()` and `shadow = fixture_str("regress/shadow_infiltrator_endgame.toml")`. For each tool call once with the arguments shown (`h`) and once with the same arguments plus `"detail": "full"` (`f`).

1. `supports` `{"spec": shadow, "group": 1}`: `h["detail"] == "headline"`; `h.get("upstream")` is none; `size(h) < 4096`; `h.rankings.len() == 10` and `h.more_rankings == f.rankings.len() - 10` (15 at `60d5498`). For each of the 10 rows: `gem_id` equals `f`'s, `dps_pct` equals `f`'s `combined_dps.pct` rounded to 2 decimals, `coverage` and `unsupported_lines` equal `f`'s when `f`'s `coverage_status` is not `"full"` and are absent otherwise, and `conditional` is true exactly when `f`'s `conditional_padding` is. Assert at least one row carries `unsupported_lines` (Extraction, rank 4 at `60d5498`) and one carries `conditional` (Ambrosia II, rank 8), so these checks are not vacuous.
2. `sensitivity` `{"spec": shadow}`: `h.get("probes")` and `h.get("slots")` are none; `size(h) < 4096`; `h.next_upgrades == f.next_upgrades`; `h.top_offence` equals the first 5 of `f.top_offence_weights` and `h.top_defence` the first 5 of `f.top_defence_weights`; `h.baseline.total_ehp` equals `f.baseline_total_ehp` rounded to 1 decimal (10204.6).
3. `optimize` with the parity options (`:939-950`) plus `"out": <tempdir>/plan.toml`: `size(h) < 10240`; `h.get("spec")` and `h.get("greedy_fill")` are none; `h.passed == f.passed` (false at `60d5498`); `h.points.used == f.tree_legality.budget.total_points_used`; `h.audit.findings` equals `f.final_audit.findings` without the `"info"` ones and is not empty; each `h.audit.passes.*` equals the `passed` flag of the matching `f.final_audit.pass*` report; the set of `h.picks[].id` equals the set of `f.provenance.nodes` keys whose `kind` is `"greedy"` or `"ws_split"`, and every `why` is non-empty; the fields of `h.node_kinds` sum to the number of `f.provenance.nodes` entries; `h.provenance_file` ends with `plan.provenance.json`.
4. `query` `{"text": "Fireball"}` (default limit 20): `size(h) < 4096` (2,262 B measured); `h.hits[].id` equals `f.hits[].id` in order; no hit has `metadata`; for the hit with the most stat lines in `f` (Prism of Belief), `h.stats` equals the first 6 of `f`'s, `h.more_stats` equals the rest, and `h.uncovered` equals the first 4 lines of `f`'s `coverage_lines` whose `status` is not `"full"`.
5. `synergy` `{"mechanic": "bleed", "limit": 5}`: `size(h) < 4096`; `h.get("enablers")` and `h.get("payoffs")` are none; for each pair, `rank`, `enabler.id`, `payoff.id` and `rationale` equal `f`'s; `h.filtered_unverified == f.filtered_unverified.total_filtered`.

Plausible wrong implementations this catches: leaving any default at `full` (`detail` missing, size limits blown by 5 to 20 times); trimming only the text block (`call_tool_json` fails); choosing the DPS column by name instead of by `metric` (on the shadow fixture `full_dps` and `combined_dps` differ, 2115.6 against 639.1, so `dps_pct` would not match); dropping unparsed or conditional lines from supports rows (ADR-0004); re-sorting or recomputing stat weights or `next_upgrades` instead of copying them; listing picks from `greedy_fill.steps` instead of the provenance (steps keep targets LNS later removed) or listing travel nodes as picks; dropping or filtering the failing run's error findings; returning every stat line of a unique (16 KB for `"Fireball"`); keeping the synergy entity lists.

### End-to-end check

Run on copies; never on `builds/` itself. The deadeye numbers are the plan at `60d5498`; spec 06 rewrites it, so if it has changed compare shapes and sizes only.

```bash
mkdir -p /tmp/s13 && cp builds/deadeye-dogfood/spec.toml builds/deadeye-dogfood/live.toml /tmp/s13/
SH=tests/fixtures/regress/shadow_infiltrator_endgame.toml
target/release/poe2lab supports $SH --json --detail headline | wc -c
target/release/poe2lab sensitivity /tmp/s13/live.toml --json --detail headline | jq '.next_upgrades | length, .[0].slot'
target/release/poe2lab optimize /tmp/s13/spec.toml --out /tmp/s13/opt.toml --json --detail headline > /tmp/s13/opt.json; echo $?
jq '{passed, points, n: (.picks | length), kinds: .node_kinds, file: .provenance_file}' /tmp/s13/opt.json
target/release/poe2lab query Fireball --json --detail headline | wc -c
target/release/poe2lab synergy --json --detail headline | wc -c
```

Then rerun the `printf` pipe from Evidence against the new binary, once as written and once with `"detail":"full"` added to every call.

Expected:

- CLI headline sizes (pretty, so about 1.3 times the compact numbers): `supports` on the shadow fixture about 3.0 KB; `optimize` about 4.4 KB, exit 0, `passed true`, points 85 of 85, 12 picks, `node_kinds` greedy 12, travel 54, required 19, ascendancy 4, quest 3 (spec 03's prototype counts), and `provenance_file` `/tmp/s13/opt.provenance.json`; `query Fireball` about 3.4 KB; `synergy` with no mechanic about 12.9 KB. `sensitivity` on the live copy lists 5 `next_upgrades`, the first for `Weapon 1` while the live sheet is unchanged (spec 07's expectation).
- MCP default wire lines: `supports` about 6 KB instead of 103 KB, `sensitivity` about 8 KB instead of 163 KB, `query "Fireball"` about 6 KB instead of 127 KB, `synergy` about 24 KB instead of 118 KB. With `"detail":"full"`: the old sizes within a few bytes.
- Engine time unchanged: the headline is built after the run, from the same report.

### Gates

`make check`, `make check-full`, `make promises` (it runs the parity test this spec extends), and `scripts/strip-comments.py check HEAD`. `web/` does not change, so `make ui-smoke` is not required.

## Done when

- [ ] MCP `supports`, `sensitivity`, `optimize`, `solve_tree`, `query` and `synergy` return the headline shapes above by default and today's full reports with `detail: "full"`; `tools/list` advertises `detail` on all six with the new descriptions.
- [ ] CLI `--json` output of the six commands is unchanged; `--detail headline` prints the MCP headline, and the parity tests check both shapes for all six.
- [ ] `src/mcp/tools.rs` and `src/cli/optimize.rs` shrank and their ratchets went down; no ratchet went up; every new file is under 450 lines.
- [ ] `mcp_ranking_tree_and_catalogue_tools_default_to_headline` failed before the change and passes after it.
- [ ] `make check`, `make check-full` and `make promises` pass.
- [ ] This spec file is deleted in the commit that lands the test (ADR-0001).

## Open questions

- Should MCP `query` and `synergy` default to `limit: 10` instead of 20? Their headlines are 8 to 10 KB at 20 entries. Recommended: not yet; keep CLI and MCP defaults equal and let the LLM pass `limit`, then revisit after a session log shows how many hits it reads.
- Should the supports headline row cap (10) follow `top` instead? Recommended: no. Ranks 11 to 25 gained under 5.3% on the deadeye plan and under 16.3% on the shadow fixture, and `detail: "full"` returns them all.
- Should `snapshot_diff` get a headline (16.5 KB text, 10.4 KB compact for live act1 against the act6 plan)? Recommended: no. Its bulk is the list of changed passives, which is the answer.
- Should the optimize headline list the tree's changes against the input spec (49 nodes added and 49 removed on the deadeye run)? Recommended: no. `picks` and `node_kinds` say why the result looks the way it does; spec 01's `what_if` and `snapshot_diff` compare trees.
