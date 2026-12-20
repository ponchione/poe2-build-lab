# 02 Headline output for `eval` and `audit`

- Status: proposed, not started. Line references are at `c75038b`.
- Depends on: nothing.
- Files touched: `src/pob/headline.rs` (new), `src/pob/mod.rs`, `src/eval.rs`, `src/guardrails/headline.rs` (new), `src/guardrails/mod.rs`, `src/mcp/tools.rs`, `src/mcp/schema.rs` (new, unless spec 01 already created it), `src/mcp/mod.rs`, `src/cli/eval.rs`, `src/cli/audit.rs`, `src/ui/api_types.rs`, `src/ui/api_pool.rs`, `src/ui/api_overview.rs`, `src/ui/api_cache.rs` (import path in a unit test), `tests/mcp_tests.rs`, `docs/architecture/ratchets.yaml` (tighten only).
- Parallel with: 03 to 09. Build 01 and 02 one after the other: both edit `src/mcp/tools.rs` and `tests/mcp_tests.rs`.

## Goal

An LLM driving the engine gets about 1 KB back from a default MCP `eval` or `audit` call instead of 21 to 26 KB, with every number it needs to decide the next step (DPS, EHP, max hits, resists, attributes against requirements, pass/fail per guardrail pass, and the error findings). The full report is one argument away (`detail: "full"`).

## Evidence

Measured with `target/release/poe2lab` built at `c75038b`, on a copy of `builds/deadeye-dogfood/spec.toml` (act6, 85 points) and on `tests/fixtures/regress/shadow_infiltrator_endgame.toml`. Reproduce the wire sizes (one output line per response, in bytes) with:

```bash
S=/tmp/slim/spec.toml   # a copy, never a file under builds/
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"m","version":"0"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"eval\",\"arguments\":{\"input\":\"$S\"}}}" \
  "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"audit\",\"arguments\":{\"spec\":\"$S\"}}}" \
  | target/release/poe2lab mcp 2>/dev/null | awk '{print NR, length($0)}'
```

Text and `structuredContent` sizes were measured separately with a small Python client that parsed each response.

| Call (deadeye copy unless noted) | Time | `content[0].text` (pretty) | `structuredContent` (compact) | Wire |
|---|---|---|---|---|
| `eval`, first call | 0.934 s | 26,137 B | 20,988 B | 49,733 B |
| `eval`, same file again | 1 to 2 ms | same | same | same |
| `audit` | 135 to 219 ms | 22,122 B | 14,917 B | 39,511 B |
| `eval`, shadow fixture | | 39,684 B | | |
| `audit`, shadow fixture | | 49,424 B | | |
| `check_tree` | under 1 ms warm | 1,257 B | | |
| `node` 46224 | | 1,979 B | | |
| `supports` | 601 ms | 58,669 B | | |
| `sensitivity` | 74 ms | 62,945 B | | |
| `optimize` | 15.7 to 17 s | about 121 KB | | |

Where the bytes go (compact JSON of each top-level key, deadeye copy):

- `eval`: `outputs` 18,992 B (718 keys), `coverage` 1,040 B, `upstream` 227 B, `character` 111 B, `skill_dps` 111 B, `worker` 103 B.
- `audit`: `pass3_starter_gear` 7,083 B, `pass4_survivability` 1,899 B, `pass1_coverage` 1,501 B, `pass6_playability` 979 B, `pass5_resources` 881 B, `pass2_config` 575 B, `tree_legality` 562 B, `findings` 427 B.

A prototype of the headline shapes below, built in Python from those same reports, measured:

| Report | Compact | Pretty |
|---|---|---|
| Deadeye `eval` headline | 1,117 B | 1,542 B |
| Deadeye `audit` headline | 946 B | 1,235 B |
| Shadow `eval` headline | 1,493 B | |
| Shadow `audit` headline (19 findings) | 4,134 B | |

MCP clients differ in which half of a tool result they give the model (from client documentation and issue reports found by web search, not verified locally): Claude Code passes only `structuredContent` when it is present, OpenCode passes only the text, and Codex passes both. Trimming only `content[0].text` therefore saves nothing in Claude Code; both halves must shrink.

## Current behavior

- MCP `eval`: `EvalToolArgs` (`src/mcp/tools.rs:177-187`) has `input`, `char`, `milestone`, `weapon_set`, `main_socket_group` and `request_timeout_secs`. The definition is at `src/mcp/tools.rs:639-656` and the dispatch arm at `:1056-1087`, which returns the full `EvalReport` (`src/eval.rs:52-76`): `input`, `input_format`, `milestone`, `upstream`, `worker`, `state_id`, `character`, `weapon_set`, `main_socket_group`, `outputs`, `non_finite_outputs`, `skill_dps`, `minion_outputs`, `non_default_config`, `effective_channel_dps`, `warnings`, `coverage` and `timings_ms`.
- MCP `audit`: `AuditToolArgs` (`src/mcp/tools.rs:199-209`), definition at `:663-668`, dispatch arm at `:1104-1116`, and `execute_audit` at `:1353-1386`, which returns the full `AuditReport` (`src/guardrails/mod.rs:130-160`): `passed`, `engine_unverified`, `input`, `input_format`, `profile`, `milestone`, `upstream`, `worker`, `tree_legality`, `headline_metrics`, `burst_metrics`, the six `pass*` reports, and `findings`. `EvalMetricsSummary` (`src/guardrails/types.rs:55-74`) holds 15 headline numbers; `AuditFinding` (`src/guardrails/types.rs:21-27`) holds `pass`, `severity`, `code` and `message`.
- Serialization: `exec_json` (`src/mcp/validation.rs:68`) calls `CallToolResult::from_serializable` (`src/mcp/protocol.rs:235-247`), which writes `serde_json::to_string_pretty(report)` into the text block "for exact CLI `--json` parity" and the same value into `structuredContent`. The test helper `call_tool_json` (`tests/mcp_tests.rs:117-157`) asserts both are equal.
- No MCP tool lets the caller choose fields or a detail level.
- The UI already has a headline projection: `HeadlineStats` (`src/ui/api_types.rs:154-181`, 25 fields) built by `build_headline_stats` (`src/ui/api_pool.rs:282-321`) from the outputs map. It is called once (`src/ui/api_overview.rs:237`) and built literally in the unit test at `src/ui/api_cache.rs:255-272`. It lacks the attribute requirements (`ReqStr`, `ReqDex`, `ReqInt`) and mana cost per second (`ManaPerSecondCost`), which are what separate "Int 57" from "Int 57 against 54 needed".
- The CLI pretty printers already print a headline (`src/cli/eval.rs:50` onward, `src/cli/audit.rs:50-193`), but `--json` (`emit`, `src/cli/mod.rs:254-279`) prints the full report.
- Full JSON consumers that must keep working: `scripts/bump-upstream.sh:81` (`eval --json`), `death_log --audit-file`, which parses a full `AuditReport` (`src/copilot/death_eval.rs:212`), `tests/guardrails_tests.rs` (`audit --json` at `:807`, `:876`, `:2222` and later), `tests/character_tests.rs:312` (`eval --json`), and the UI, which calls the library directly.
- MCP tests that read full fields: the parity test `mcp_pob_tools_match_cli_json_and_reuse_single_supervisor` (`tests/mcp_tests.rs:679`) compares MCP `eval` and `audit` with CLI `--json` (`:689-702`, `:808-840`), reads `outputs.Life` and `outputs.FullDPS` (`:716-727`), reads `tree_legality.budget.strict_ws_pool` (`:809-812`, `:828-831`), and compares a final eval with the first (`:981-993`). `tests/character_tests.rs:520-536` reads `structuredContent.character.class_name` from an MCP `eval`.
- The cli-mcp primitive in `docs/architecture/primitives.yaml` requires "CLI --json and MCP tool responses wrap the same library services with verified JSON parity".
- Ratchets (`docs/architecture/ratchets.yaml`): `src/mcp/tools.rs` 1675 of 1675 lines, `src/guardrails/mod.rs` 495 of 495; other files 450 (`src/pob/mod.rs` has 448, `src/eval.rs` 339). Layers: `pob` L1, `eval` and `guardrails` L2, `mcp`, `cli` and `ui` L4.

## Design

### Decisions

- Parameter: `detail`, a string enum `"headline"` or `"full"`, on MCP `eval` and `audit`. `eval` also gets `outputs`, a list of PoB2 output key names to add to the headline (for example `["PoisonDPS"]`), so a question about one extra number does not cost 19 KB. `audit` gets no field list: its detail lives in six nested pass reports, and `detail: "full"` covers the rare need. `outputs` together with `detail: "full"` is an invalid-argument error, because full already has every key.
- Default: MCP `detail` defaults to `"headline"`. ADR-0007 says to migrate callers rather than keep the old shape behind a flag. MCP callers are LLM sessions, which read the tool description each session, plus this repo's tests, which this spec migrates. No program consumes MCP `eval` or `audit` output.
- CLI: `poe2lab eval --json` and `poe2lab audit --json` keep printing the full report by default and gain `--detail headline|full` (default `full`). Their consumers are programs (`scripts/bump-upstream.sh:81`, `death_log --audit-file`, `tests/guardrails_tests.rs`, `tests/character_tests.rs`) that need full reports and have no context limit. The flag keeps the cli-mcp parity invariant checkable for both shapes. `--detail` changes only `--json` output; the pretty printers stay as they are.
- Projection, not a second engine call: `EvalReport::headline` and `AuditReport::headline` build the headline from the report already computed, so headline numbers equal the full report's bit for bit and timings do not change. The saving is context, not engine time.
- One headline source: `HeadlineStats` and its builder move from `src/ui/` to `src/pob/headline.rs` (L1, below both `eval` and `ui`), and both the UI overview and the eval headline use it (ADR-0007). The UI JSON does not change. The attribute requirements and mana cost go in separate fields of the eval headline rather than into `HeadlineStats`, so the UI shape stays fixed.
- Findings stay whole: the audit headline keeps every non-info finding with its full message, because the message is the actionable part ("Cold Resistance is 60%, below milestone floor 70%"). That is why the shadow audit headline is 4.1 KB: it has 19 findings.

### Types

`src/pob/headline.rs` (new; mount with `pub mod headline;` in `src/pob/mod.rs`, which keeps that file at 449 of 450 lines; callers import `crate::pob::headline::{HeadlineStats, ReportDetail}`):

```rust
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ReportDetail {
    #[default]
    Headline,
    Full,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct HeadlineStats { /* the 25 fields of src/ui/api_types.rs:155-181, unchanged */ }

impl HeadlineStats {
    pub fn from_outputs(outputs: &BTreeMap<String, OutputScalar>) -> Self { /* body of src/ui/api_pool.rs:282-321, unchanged */ }
}
```

`src/eval.rs` (stays under 450 lines):

```rust
#[derive(Debug, Clone, Serialize)]
pub struct EvalHeadlineReport {
    pub detail: ReportDetail,
    pub input: String,
    pub input_format: InputFormat,
    pub milestone: Option<String>,
    pub state_id: u64,
    pub character: CharacterSummary,
    pub weapon_set: u8,
    pub main_socket_group: usize,
    pub headline: HeadlineStats,
    pub requirements: AttributeRequirements,
    pub mana_cost_per_sec: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_channel_dps: Option<f64>,
    pub skill_dps: Vec<SkillDpsHeadline>,
    pub coverage: CoverageHeadline,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub non_finite: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub outputs: BTreeMap<String, Option<OutputScalar>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AttributeRequirements { pub str: Option<f64>, pub dex: Option<f64>, pub int: Option<f64> }

#[derive(Debug, Clone, Serialize)]
pub struct SkillDpsHeadline { pub name: String, pub dps: f64 }

#[derive(Debug, Clone, Serialize)]
pub struct CoverageHeadline { pub passives: CoverageCount, pub items: CoverageCount, pub gems: CoverageCount }

#[derive(Debug, Clone, Serialize)]
pub struct CoverageCount { pub total: usize, pub issues: Vec<String> }

impl EvalReport {
    pub fn headline(&self, extra_outputs: &[String]) -> EvalHeadlineReport;
}
```

Field rules: `detail` is always `Headline`. `headline` is `HeadlineStats::from_outputs(&self.outputs)`. `requirements` reads `ReqStr`, `ReqDex` and `ReqInt` (null when PoB2 omits the key, as `ReqStr` is on the shadow fixture). `mana_cost_per_sec` reads `ManaPerSecondCost`. `skill_dps` keeps `name` and `dps` of every `SkillDpsEntry`. `coverage` gives the totals and the names of the passives, items and gems with unparsed or partial lines (`CoverageReport`, `src/pob/protocol.rs:136-146`). `non_finite` lists the headline source keys (FullDPS, TotalEHP, the max hits and so on) that appear in `non_finite_outputs`, because `HeadlineStats` reports those as 0 and the LLM must not read 0 as real. `outputs` has one entry per requested key: the value from `outputs`, else the string from `non_finite_outputs` as `OutputScalar::String`, else null. Dropped: `upstream`, `worker`, the full `outputs`, `non_finite_outputs`, `minion_outputs`, `minion_non_finite_outputs`, `non_default_config` and `timings_ms`. `state_id` and `character` stay because tests and the LLM use them (`tests/mcp_tests.rs:690`, `tests/character_tests.rs:533`).

`src/guardrails/headline.rs` (new). `src/guardrails/mod.rs` is at its 495-line cap, so move `impl AuditReport { has_finding_code, error_codes }` (`src/guardrails/mod.rs:162-174`) into the new file and add `mod headline;` plus `pub use headline::AuditHeadlineReport;`; the file shrinks by about 12 lines, then run `make tighten-ratchets`.

```rust
#[derive(Debug, Clone, Serialize)]
pub struct AuditHeadlineReport {
    pub detail: ReportDetail,
    pub passed: bool,
    pub engine_unverified: bool,
    pub input: String,
    pub profile: String,
    pub milestone: String,
    pub tree_legal: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tree_violations: Vec<TreeViolation>,
    pub points: PointsHeadline,
    pub passes: PassesHeadline,
    pub findings: Vec<AuditFinding>,
    pub info_findings: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headline_metrics: Option<EvalMetricsSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub burst_metrics: Option<EvalMetricsSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PointsHeadline { pub used: u32, pub cap: u32, pub ascendancy_used: u32, pub ascendancy_cap: u32 }

#[derive(Debug, Clone, Serialize)]
pub struct PassesHeadline {
    pub coverage: Option<bool>,
    pub config: Option<bool>,
    pub starter_gear: Option<bool>,
    pub survivability: Option<bool>,
    pub resources: Option<bool>,
    pub playability: Option<bool>,
}

impl AuditReport {
    pub fn headline(&self) -> AuditHeadlineReport;
}
```

Field rules: `tree_legal` and `tree_violations` come from `tree_legality`; `points` from `tree_legality.budget` (`total_points_used`, `total_points_cap`, `ascendancy_points_used`, `ascendancy_points_cap`). Each `passes` field is the `passed` flag of its pass report, or null when the pass did not run. `findings` keeps every finding whose severity is not `info`, in report order; `info_findings` counts the rest. Dropped: `input_format`, `upstream`, `worker` and the six pass reports.

### MCP changes

- `EvalToolArgs` gains `detail: ReportDetail` and `outputs: Vec<String>`; `AuditToolArgs` gains `detail: ReportDetail`. Both structs already use `#[serde(default)]`, so a missing `detail` means `Headline`.
- Add a `p_detail()` helper next to the other prop helpers: `{"type": "string", "enum": ["headline", "full"], "default": "headline", "description": "headline: about 1 KB of key numbers (default). full: the complete report."}`. Add it to the `eval` and `audit` definitions, and add `p_strs("outputs", "Extra PoB2 output keys to include with the headline, for example [\"PoisonDPS\"]. Not allowed with detail=full.")` to `eval`.
- New descriptions. `eval`: "Evaluate a BuildSpec, PoB2 XML, share code, or character against headless PoB2. Returns a headline (DPS, EHP, max hits, resists, attributes against requirements, coverage issues) by default; pass detail=full for all PoB2 outputs or outputs=[...] for specific extra keys." `audit`: "Run the 6-pass Anti-PoB-Warrior guardrail audit using the persistent PoB2 worker. Returns pass/fail per pass, every warning and error finding, and headline metrics by default; pass detail=full for every pass report."
- Dispatch: compute the report exactly as today, then `match a.detail { ReportDetail::Full => exec_json(Ok(report)), ReportDetail::Headline => exec_json(Ok(report.headline(&a.outputs))) }` for `eval`, and the same with `report.headline()` for `audit` (read `a.detail` before `execute_audit` consumes `a`). Errors from the engine still go through `exec_json` unchanged.

Example request and default response (deadeye copy; values from the measured full report, shape from the prototype):

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"eval","arguments":{"input":"/tmp/slim/spec.toml"}}}
```

```json
{
  "detail": "headline",
  "input": "/tmp/slim/spec.toml",
  "input_format": "build_spec_toml",
  "milestone": "act6",
  "state_id": 1,
  "character": { "class_name": "Ranger", "class_internal_id": 2, "ascend_name": "Deadeye", "ascend_internal_id": "Ranger1", "level": 62 },
  "weapon_set": 1,
  "main_socket_group": 1,
  "headline": {
    "full_dps": 10701.173886312, "total_dps": 10701.173886312, "combined_dps": 10701.173886312,
    "life": 1734.0, "energy_shield": 803.0, "mana": 547.0, "total_ehp": 7043.6350503873,
    "phys_max_hit": 2537.0, "fire_max_hit": 10148.0, "cold_max_hit": 6343.0, "lightning_max_hit": 6857.0, "chaos_max_hit": 2810.0,
    "fire_res": 75.0, "cold_res": 60.0, "lightning_res": 63.0, "chaos_res": 24.0,
    "spirit_unreserved": 10.0, "mana_unreserved": 547.0, "mana_regen": 52.5, "life_regen": 14.0,
    "str": 122.0, "dex": 129.0, "int": 57.0, "crit_chance": 5.0, "crit_multi": 200.0
  },
  "requirements": { "str": 57.0, "dex": 109.0, "int": 54.0 },
  "mana_cost_per_sec": 77.8734,
  "skill_dps": [{ "name": "Poisonburst Arrow", "dps": 10701.173886312 }],
  "coverage": {
    "passives": { "total": 94, "issues": ["Clean Shot"] },
    "items": { "total": 13, "issues": ["Thawing Charm"] },
    "gems": { "total": 9, "issues": ["Wind Dancer", "Herald of Plague"] }
  },
  "warnings": []
}
```

Default `audit` response on the same copy:

```json
{
  "detail": "headline",
  "passed": false,
  "engine_unverified": false,
  "input": "/tmp/slim/spec.toml",
  "profile": "balanced",
  "milestone": "act6",
  "tree_legal": true,
  "points": { "used": 85, "cap": 85, "ascendancy_used": 4, "ascendancy_cap": 4 },
  "passes": { "coverage": true, "config": true, "starter_gear": true, "survivability": false, "resources": true, "playability": true },
  "findings": [
    { "pass": 4, "severity": "error", "code": "BELOW_ELEMENTAL_RESIST_FLOOR", "message": "Cold Resistance is 60%, below milestone floor 70%" },
    { "pass": 4, "severity": "error", "code": "BELOW_ELEMENTAL_RESIST_FLOOR", "message": "Lightning Resistance is 63%, below milestone floor 70%" }
  ],
  "info_findings": 1,
  "headline_metrics": {
    "full_dps": 10701.173886312, "combined_dps": 10701.173886312, "total_dps": 10701.173886312, "total_dot_dps": 0.0,
    "total_ehp": 7043.6350503873, "life": 1734.0, "energy_shield": 803.0,
    "phys_max_hit": 2537.0, "fire_max_hit": 10148.0, "cold_max_hit": 6343.0, "lightning_max_hit": 6857.0, "chaos_max_hit": 2810.0,
    "spirit_unreserved": 10.0, "mana_unreserved": 547.0
  }
}
```

### Expected sizes

| Call | Before: text / structured / wire | After (default), compact structured / pretty text |
|---|---|---|
| Deadeye `eval` | 26,137 / 20,988 / 49,733 B | about 1,100 / 1,550 B; about 3 KB on the wire |
| Deadeye `audit` | 22,122 / 14,917 / 39,511 B | about 950 / 1,250 B; about 2.5 KB on the wire |
| Shadow `eval` | 39,684 B text | about 1,500 B compact |
| Shadow `audit` | 49,424 B text | about 4,100 B compact |

The "after" numbers come from the Python prototype of these exact shapes; the wire figures are estimates (pretty text escaped inside the JSON-RPC line, plus the compact copy).

### CLI changes

`EvalArgs` (`src/cli/eval.rs:11-35`) and `AuditArgs` (`src/cli/audit.rs:10-30`) gain:

```rust
/// JSON detail level for --json: full report (default) or the MCP headline
#[arg(long, value_enum, default_value_t = ReportDetail::Full)]
pub detail: ReportDetail,
```

In `run`, when `json_output` and `detail == Headline`, emit `report.headline(&[])` (eval) or `report.headline()` (audit); `audit` keeps its exit status from `report.passed`. Otherwise behavior is unchanged.

## Out of scope

- `supports` (58.7 KB), `sensitivity` (62.9 KB) and `optimize` (about 121 KB). They are larger than `eval`, but an LLM calls them once per gem or gear question, not on every iteration, and each needs its own headline design. See open questions.
- Switching the MCP text block from pretty to compact JSON for every tool; `CallToolResult::from_serializable` documents pretty text as the CLI parity contract.
- Minion builds: the headline has no minion block. The FullDPS headline covers what PoB2 counts in FullDPS; use `outputs` or `detail: "full"` for minion outputs. Not verified: whether FullDPS includes minion damage for every minion build.
- The 20.7 KB `tools/list` payload, which is paid once per session.
- Any change to UI JSON or `web/`.

## Build steps

1. Make room under the `src/mcp/tools.rs` ratchet (1675 of 1675 lines). If `src/mcp/schema.rs` does not exist yet (spec 01 does the same step), move `type Prop`, `tool_def` and the `p_*` helpers (`src/mcp/tools.rs:394-517`) into a new `src/mcp/schema.rs` with `pub(super)` visibility, mount it in `src/mcp/mod.rs`, import it in `tools.rs`, and run `make tighten-ratchets`. `tools/list` must not change in this step: compare its bytes before and after with the `printf` pipe from Evidence (send `{"jsonrpc":"2.0","id":2,"method":"tools/list"}`).
2. Create `src/pob/headline.rs` with `ReportDetail`, and move `HeadlineStats` (`src/ui/api_types.rs:154-181`) and `build_headline_stats` (`src/ui/api_pool.rs:282-321`, renamed to `HeadlineStats::from_outputs`) into it. Mount it with `pub mod headline;` in `src/pob/mod.rs`. Update the users: `OverviewEvalBlock` (`src/ui/api_types.rs:184-185`), `src/ui/api_pool.rs:20`, `src/ui/api_overview.rs:24` and `:237`, and the import in the unit test at `src/ui/api_cache.rs:255`. The UI JSON must not change.
3. Add `EvalHeadlineReport`, its helper types and `EvalReport::headline` to `src/eval.rs`.
4. Create `src/guardrails/headline.rs`: move `impl AuditReport { has_finding_code, error_codes }` from `src/guardrails/mod.rs:162-174`, add `AuditHeadlineReport`, `PointsHeadline`, `PassesHeadline` and `AuditReport::headline`, and add `mod headline;` and `pub use headline::AuditHeadlineReport;` to `src/guardrails/mod.rs`.
5. MCP: add the fields to `EvalToolArgs` and `AuditToolArgs`, add `p_detail()` to the prop helpers, add the props and new descriptions to the `eval` and `audit` definitions, and branch on `detail` in the two dispatch arms. Reject `outputs` with `detail: "full"`, and reject empty strings in `outputs`, with `invalid_arg`.
6. CLI: add `--detail` to `EvalArgs` and `AuditArgs` and branch in both `run` functions.
7. Migrate the MCP tests. In `mcp_pob_tools_match_cli_json_and_reuse_single_supervisor`, add `"detail": "full"` to the `eval` calls at `tests/mcp_tests.rs:689`, `:706` and `:982` and to the `audit` calls at `:808` and `:826`. In the same test, add one headline parity pair for each tool: MCP `eval` with `{"input": shadow_fixture, "weapon_set": 1}` against `run_cli_json(&["eval", &shadow_fixture, "--weapon-set", "1", "--detail", "headline"], false)` (strip `state_id`), and MCP `audit` with `{"spec": shadow_fixture}` against `run_cli_json(&["audit", &shadow_fixture, "--detail", "headline"], true)`. The cli-mcp primitive requires that parity. `tests/mcp_tests.rs:1099`, `:1147`, `:1197` and `tests/character_tests.rs:520-536` read only `isError` and `character` and need no change.
8. Add the behavioral test below, run `scripts/strip-comments.py check HEAD` and `make tighten-ratchets`, then the gates.

## Verification

### Behavioral test

Add `mcp_eval_and_audit_default_to_headline` to `tests/mcp_tests.rs`, using `StdioMcpClient` and `call_tool_json` (`tests/mcp_tests.rs:117-157`). `call_tool_json` already asserts that `content[0].text` parses to the same value as `structuredContent`, so both halves are covered.

1. `ensure_default_index_db()`, spawn and initialize the client, `let shadow = fixture_str("regress/shadow_infiltrator_endgame.toml")`.
2. `let h = call_tool_json("eval", {"input": shadow, "weapon_set": 1})` and `let f = call_tool_json("eval", {"input": shadow, "weapon_set": 1, "detail": "full"})`. Assert `h["detail"] == "headline"`, `h.get("outputs").is_none()`, `h.get("upstream").is_none()`, and `serde_json::to_vec(&h).len() < 2048`. Assert `h.headline.full_dps == f.outputs.FullDPS`, `h.headline.total_ehp == f.outputs.TotalEHP`, `h.headline.int == f.outputs.Int`, `h.requirements.int == f.outputs.ReqInt` (157.0), `h.requirements.str` is null, and `h.character == f.character`.
3. `let o = call_tool_json("eval", {"input": shadow, "weapon_set": 1, "outputs": ["Life", "NoSuchOutput"]})`. Assert `o.outputs.Life == f.outputs.Life` and `o.outputs.NoSuchOutput` is null.
4. `let ah = call_tool_json("audit", {"spec": shadow})` and `let af = call_tool_json("audit", {"spec": shadow, "detail": "full"})`. Assert `ah.passed == af.passed`, `ah.get("pass3_starter_gear").is_none()`, `serde_json::to_vec(&ah).len() < 6144`, each `ah.passes.*` equals the `passed` flag of the matching `af.pass*` report (coverage to `pass1_coverage`, and so on), `ah.findings` equals `af.findings` filtered to severity other than `"info"`, `ah.info_findings` equals the number of info findings, and `ah.headline_metrics == af.headline_metrics`.

Shadow values at `c75038b`: FullDPS 2115.6281574735, TotalEHP 10204.56465619, Int 161, ReqInt 157, no ReqStr. The headline prototype for this fixture measured 1,493 B (eval) and 4,134 B (audit) compact, so the 2,048 B and 6,144 B limits leave room without hiding a regression to 40 KB. The test fails for each plausible wrong implementation: leaving the default at `full` (`outputs` present, size over the limit); trimming only the text block (`call_tool_json` fails on the text/`structuredContent` mismatch); computing the headline from a separate projected engine call or a different weapon set (values differ from `full`); writing 0 for a missing requirement (`requirements.str` not null); and dropping error findings or keeping info findings (findings differ).

### End-to-end check

Run on a copy, never on `builds/` itself. The deadeye values are the plan at `c75038b`; spec 06 rewrites that plan, so if it has changed, compare shapes and sizes only.

```bash
mkdir -p /tmp/slim && cp builds/deadeye-dogfood/spec.toml /tmp/slim/spec.toml
# MCP: rerun the printf pipe from Evidence, then again with "detail":"full" added to both calls
target/release/poe2lab eval /tmp/slim/spec.toml --json | wc -c
target/release/poe2lab eval /tmp/slim/spec.toml --json --detail headline | wc -c
target/release/poe2lab audit /tmp/slim/spec.toml --json --detail headline | wc -c
```

Expected:

- MCP default: about 3 KB per `eval` line and about 2.5 KB per `audit` line on the wire (were 49,733 B and 39,511 B). With `"detail":"full"`: the old sizes, within a few bytes.
- The default `eval` response matches the example above: FullDPS 10701.17, TotalEHP 7043.64, cold_res 60, lightning_res 63, int 57 against `requirements.int` 54, `mana_cost_per_sec` 77.87.
- The default `audit` response matches the example above: `passed false`, `passes.survivability false`, two `BELOW_ELEMENTAL_RESIST_FLOOR` errors, `info_findings 1`.
- CLI: plain `--json` unchanged at about 26 KB; `--detail headline` about 1.5 KB for `eval` and 1.2 KB for `audit`, the same JSON as the MCP default text apart from `state_id`.
- Engine time is unchanged: `eval` of the same file stays at 1 to 2 ms and `audit` at 135 to 220 ms.

### Gates

`make check`, `make check-full`, `make promises`. `web/` does not change, so `make ui-smoke` is not required; the UI overview tests (`tests/ui_e2e_tests.rs:535-550`, `web/ui.test.mjs`) cover the moved `HeadlineStats`.

## Done when

- [ ] MCP `eval` and `audit` return the headline shapes above by default and the full reports with `detail: "full"`; `tools/list` advertises `detail` (and `outputs` on `eval`).
- [ ] `HeadlineStats` lives in `src/pob/headline.rs`, the UI uses it from there, and `build_headline_stats` is gone.
- [ ] `poe2lab eval --json` and `audit --json` print the full report unchanged; `--detail headline` prints the MCP headline, and the parity test checks both shapes.
- [ ] `mcp_eval_and_audit_default_to_headline` failed before the change and passes after it.
- [ ] `make check`, `make check-full` and `make promises` pass; `src/guardrails/mod.rs` and `src/mcp/tools.rs` ratchets went down, none went up.
- [ ] This spec file is deleted in the commit that lands the test (ADR-0001).

## Open questions

- Should `supports` (58.7 KB), `sensitivity` (62.9 KB) and `optimize` (about 121 KB) get headline modes too? Recommended: yes, one small spec each once spec 01 is in use, because they are the next-largest responses; first record which of their fields an LLM session actually reads.
- Should CLI `--json` also default to the headline? Recommended: no. Its consumers are scripts and tests that need the full report and have no context limit.
- Should the MCP text block switch from pretty to compact JSON for every tool (about 30% smaller text)? Recommended: not now. It breaks the documented byte parity with CLI `--json`, and Claude Code reads only `structuredContent`, which is already compact on the wire.
- Should long finding messages be shortened in the audit headline (the shadow fixture's 19 findings take 4.1 KB)? Recommended: no. The message carries the measured value and the floor, which is what the LLM acts on.
