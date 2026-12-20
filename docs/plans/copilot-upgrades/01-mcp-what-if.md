# 01 MCP `what_if` tool

- Status: proposed, not started. Line references are at `c75038b`.
- Depends on: nothing.
- Files touched: `src/optimizer/what_if.rs` (new), `src/optimizer/what_if_patch.rs` (new), `src/optimizer/mod.rs`, `src/mcp/what_if.rs` (new), `src/mcp/schema.rs` (new, unless spec 02 already created it), `src/mcp/mod.rs`, `src/mcp/tools.rs`, `src/cli/what_if.rs` (new), `src/cli/mod.rs`, `src/ui/api_preview.rs`, `tests/mcp_tests.rs`, `docs/architecture/ratchets.yaml` (tighten only).
- Parallel with: 03 to 09. Build 01 and 02 one after the other: both edit `src/mcp/tools.rs` and `tests/mcp_tests.rs`.

## Goal

An LLM asks "what happens if I drop Arcane Alchemy, or swap it for X?" or "why is each branch of this tree here?" and gets one compact table from one MCP call, in well under a second. Each row gives points, DPS and EHP change, attributes against requirements, new PoB2 requirement warnings and the guardrail terms that moved, so a node that holds up a gear requirement never looks like dead weight.

## Evidence

Measured with `target/release/poe2lab` built at `c75038b`, on a copy of `builds/deadeye-dogfood/spec.toml` (Ranger Deadeye level 62, act6, balanced profile, 85/85 points, 4/4 ascendancy) and on `tests/fixtures/regress/shadow_infiltrator_endgame.toml`. MCP calls went over stdio; this reproduces the eval and audit wire sizes (one output line per response, in bytes):

```bash
S=/tmp/whatif/spec.toml   # a copy, never a file under builds/
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"m","version":"0"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"eval\",\"arguments\":{\"input\":\"$S\"}}}" \
  "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"audit\",\"arguments\":{\"spec\":\"$S\"}}}" \
  | target/release/poe2lab mcp 2>/dev/null | awk '{print NR, length($0)}'
```

The raw worker numbers came from a scratch Python script that started `.runtime/bin/luajit lua/pob2_worker.lua` the way `PobSupervisor` does, loaded the XML from `poe2lab export`, and sent one `delta` request (`lua/pob2_worker.lua:1541`) with `include_requirement_warnings: true`.

| Measurement | Result |
|---|---|
| `eval`, first call (worker boot plus load) | 0.934 s; 49,733 B on the wire (26,137 B pretty text plus 20,988 B `structuredContent`) |
| `eval`, same file again | 1 to 2 ms |
| `eval` after an `audit` (worker reloads the build) | 104 ms |
| `check_tree` | 34 ms cold, under 1 ms warm, 1,257 B |
| Explaining 62 branches today: 62 variant spec files and 62 `eval` calls | 13.15 s (212 ms each); 1,620,711 B of text; 3,084,119 B on the wire |
| The same 62 branches plus the base as one raw `delta` batch (18 output keys) | 0.142 s |
| 85 single-root removals plus the base as one raw `delta` batch | 0.11 to 0.195 s; 1.3 to 2.3 ms per override; 36,853 B |
| One raw `delta` call with a single override | 1.5 to 2.3 ms |
| UI `eval-preview` on the live sheet (19 nodes, act1) | 7 to 24 ms, 307 B; removing 56651 returns `legal: false`, `DISCONNECTED_NODE`, and no numbers |
| Prototype explain table in the row format below, 62 rows | about 13.9 KB of compact JSON |
| Shadow fixture, 84 branches, one raw `delta` batch | 0.37 s |

What the table must show, on the deadeye copy (base FullDPS 10701.17, TotalEHP 7043.64, Str/Dex/Int 122/129/57 against requirements 57/109/54, Mana 547):

- Removing 46224 (Arcane Alchemy, a leaf notable) leaves FullDPS and TotalEHP unchanged. Int drops from 57 to 47 against 54, Mana and ManaUnreserved drop by 20, and ManaRegenRecovery by 1.9; 11 outputs change. PoB2 warns "You do not meet the Intelligence requirement of Windrunner Coat, Hawker's Jacket". A full `audit` of that variant adds `UNMET_ATTRIBUTE_REQUIREMENT`, `POB_REQUIREMENT_WARNING` and `STARTER_GEAR_RESOURCES_FAILED`. Arcane Alchemy holds up the body armour's Int requirement; a DPS/EHP-only table would call it dead weight.
- Node 49799 (Mana Flask Recovery) is the travel node in front of 46224. A raw delta that removes only 49799 changes 0 of 712 delta outputs, because a Tier A delta does not drop the now-disconnected 46224. A spec file without 49799 fails to load with `APPLIED_STATE_MISMATCH dropped_passives=[46224]`. The honest answer to "remove 49799" is the branch {49799, 46224}: 2 points, with the same numbers as removing 46224.
- In the whole tree, only these two branches change neither DPS nor EHP, and both break the Int requirement.
- Shadow fixture: 14 of 84 branches break an Int or Dex requirement. Removing the Int Attribute node 31950 (it also disconnects 21080) or 42736 drops Int from 161 to 156 against 157 and adds "You do not meet the Intelligence requirement of Fireball"; FullDPS 2115.63 and TotalEHP 10204.56 do not move.

## Current behavior

- MCP tools: `TOOL_NAMES` (`src/mcp/tools.rs:48-68`) lists 19 tools, and none accepts a node patch. Each build-taking tool resolves its target with `resolve_mcp_target(paths, explicit, char, field, live)` (`src/mcp/validation.rs:37-58`). With `live = true` a character target becomes `builds/<slug>/live.toml` at `current_milestone` (`src/character/live.rs:40-51`); only `item_eval` and `death_log` pass `true` (`src/mcp/tools.rs:1170-1176`, `:1188-1194`). Responses go through `exec_json` (`src/mcp/validation.rs:68`) and `CallToolResult::from_serializable` (`src/mcp/protocol.rs:239`), which puts pretty JSON in `content[0].text` and the same value in `structuredContent`.
- `audit` shows the resolution pattern to copy: `execute_audit` (`src/mcp/tools.rs:1353-1386`) calls `load_buildspec_input`, then `apply_requested_milestone_if_needed` (`src/guardrails/runner.rs:264`), then `ctx.with_audit_resources` (`src/mcp/context.rs:278`), which hands over the supervisor and `AuditResources` (`src/guardrails/mod.rs:100-108`: graph, db, keys, milestones, guardrails, starter profiles).
- The worker caches exactly one loaded build, keyed by XML hash (`ensure_loaded_xml_inner`, `src/pob/supervisor.rs:154-173`); `ensure_loaded_xml_fast` (`:150`) also reuses a load made with coverage. `delta_with_options` (`src/pob/supervisor.rs:275`) runs a batch of `DeltaOverride` (`src/pob/delta.rs:81`) against the loaded state. `DeltaNodeAdd` (`:8`) carries `alloc_mode` (weapon set 0 to 3), `attribute` ("Strength", "Dexterity" or "Intelligence") and `variant_effect_id`. `DeltaRequestOptions` (`:64`) projects output keys and turns on `requirement_warnings`, which come back on `DeltaResult` (`:115`, field at `:131`); Lua collects them at `lua/pob2_worker.lua:626`. Tier A deltas have no applied-state echo; only `load` and `mutate` do (ADR-0003).
- UI what-if: `POST /api/characters/{slug}/eval-preview` (`src/ui/server.rs:89`) runs `eval_preview_sync` (`src/ui/api_preview.rs:53-285`). It resolves only `live.toml` (`resolve_live_spec`, `src/ui/api.rs:730-740`), caches the resolved spec and base XML under `PreviewSpecKey` (`src/ui/api_preview.rs:67-103`), applies adds and removes to a spec copy (`:104-172`, with attribute names parsed by `normalize_pob2_attr_choice`, `:42-51`), validates with `validate_tree_inferred` (`:174-175`), picks the target weapon set and points delta (`:177-191`), and returns `legal: false` with zero deltas on any violation (`:193-200`). Otherwise it runs one delta with the 11 `EVAL_PREVIEW_OUTPUT_KEYS` (`src/ui/api_cache.rs:20`) and `include_requirement_warnings: Some(false)` (`src/ui/api_preview.rs:228-233`), and caches the baseline (`CachedPreviewBaseline`, `src/ui/api_cache.rs:178`). Request and response types are at `src/ui/api_types.rs:209-246`. Web callers: `web/core.js:398`, `web/api.js:175`, `web/tree-canvas.js:355`, `web/tree-hud.js:190-232`. Tests: `tests/ui_e2e_tests.rs:726-800` (the preview's full_dps delta must be within 1.0 of a full eval delta) and the cache unit test at `src/ui/api_cache.rs:283`.
- Optimizer batch removal: `enumerate_removable_set0_branches` (`src/optimizer/greedy_support.rs:289-376`) adds structural protections (weapon-set grants, alternate class starts, point grants, multiple choice, keystone or jewel radius) and wraps `crate::tree::weapon_set::enumerate_removable_set0_branches` (`src/tree/weapon_set/branches.rs:396-423`). That returns each cut branch (a root plus every Set 0 node that disconnects with it) with its paid point cost, sorted by size. `eval_branch_removals` (`src/optimizer/greedy_support.rs:402-447`) sends them as one delta batch and scores each with `evaluate_outputs_objective_fast` (`src/optimizer/objective.rs:90`) into `ObjectiveMetrics` (`:21-44`). The barrier terms are `resist_deficit`, `max_hit_deficit`, `recovery_deficit`, `resource_deficit` and `clear_dps_deficit`, plus `str_deficit`, `dex_deficit` and `int_deficit`. An attribute shortfall adds deficit/100 to `resource_deficit` when `require_attributes_met` is set (`src/optimizer/objective.rs:259-266`); all three profiles set it (`profiles/guardrails.toml:34`, `:174`, `:314`). The optimizer calls the enumerator with `max_branch_size` 14 and protects `tree.required` (`src/optimizer/greedy_refine.rs:51-63`).
- `objective_delta_opts(include_minion, include_req_warnings)` (`src/optimizer/output_proj.rs:138`) projects `OBJECTIVE_OUTPUT_KEYS` (`:9`). That list already holds every key this tool reports: FullDPS, TotalEHP, the five MaximumHitTaken keys, the four resists, Life, EnergyShield, Mana, ManaUnreserved, SpiritUnreserved, ManaRegenRecovery, LifeRegenRecovery, Str, Dex, Int, ReqStr, ReqDex and ReqInt.
- Milestone and profile resolution: explicit value, else `spec.meta.milestone` or `spec.meta.profile`, else the file default (`src/guardrails/mod.rs:200-213`); floors come from `guardrail_profile.survivability_for_milestone(milestone)` (`src/guardrails/mod.rs:403`). Sustain flags come from `spec_has_claimed_mana_sustain` and `spec_has_claimed_life_sustain` (used at `src/optimizer/greedy.rs:728-729`).
- Legality: `validate_tree_inferred` (`src/tree/legality.rs:524`) returns `(EngineTreeGrants, TreeValidationReport)`. Disconnected main-tree nodes raise `DISCONNECTED_NODE` with `node_ids` (`:993`), weapon-set path breaks raise `WEAPON_SET_PATH_VIOLATION` (`:1006`), and disconnected ascendancy nodes raise `DISCONNECTED_NODE` (`:1047`). Budget fields are in `PointBudgetSummary` (`:465`).
- CLI parity: every MCP tool has a CLI subcommand (`src/cli/mod.rs:86-139`); the `character_*` tools map to `char list/show/use` and `snapshot_diff` maps to `snapshot diff`. The cli-mcp primitive in `docs/architecture/primitives.yaml` requires that "CLI --json and MCP tool responses wrap the same library services with verified JSON parity". Library services follow `run_supports_service` / `supports_with_supervisor` (`src/optimizer/services.rs:17-77`) with `with_booted_supervisor` (`src/optimizer/helpers.rs:113`).
- Ratchets (`docs/architecture/ratchets.yaml`): `src/mcp/tools.rs` is capped at 1675 lines and has 1675; new files are capped at 450. Layers (`scripts/archcheck.py:38-60`): `tree` and `pob` L1, `guardrails` L2, `optimizer` L3, `mcp`, `cli` and `ui` L4.

## Design

### Decisions

- Name and target: the tool is `what_if`. It takes `spec` or `char`, plus `milestone`, `profile`, `strict_ws_pool` and `request_timeout_secs`, with the same names and meaning as `audit` (`src/mcp/tools.rs:201-209`), so an LLM that knows `audit` already knows them. It adds one flag, `live`: with `char` (or the active character), `live: true` evaluates `builds/<slug>/live.toml` at the character's current milestone through `resolve_mcp_target(..., live)`. The owner iterates on both the plan and the live sheet, and `live` reuses the resolver that `item_eval` and `death_log` already use. `live: true` together with `spec` is an invalid-argument error.
- Patch shape: `patches` is a list. Each patch has an optional `label`, `add` (objects with `id`, `weapon_set` 0 to 3, `attribute` "str", "dex" or "int", and `variant_effect_id`) and `remove` (node ids). This matches the UI's `PreviewAddNode` (`src/ui/api_types.rs:209-215`) and the worker's `DeltaNodeAdd`, so both callers share one type. Adding a node that is already allocated re-allocates it with the new weapon set, attribute or variant; that is how you test a different attribute choice, and the UI does the same today (`src/ui/api_preview.rs:105-118`).
- Removal cascades: removing a node also removes every node that only connected through it, and the row lists those in `cascade`. Without this, "remove 49799" either reports a raw delta that changes nothing (Tier A does not drop the orphaned 46224) or fails as illegal with no numbers, and both answers mislead. The UI keeps its strict behavior (`RemovalPolicy::Reject`, illegal with no numbers), because its HUD saves exactly what the user staged.
- Explain mode: `explain: true` scores every removable Set 0 branch from `enumerate_removable_set0_branches` with no extra protected nodes, so required nodes get rows too (flagged). Rows are sorted by `per_pt` ascending: the DPS% plus EHP% that the branch is worth per point, so dead weight comes first. Ties go to rows with `breaks: false` first, then lower root id.
- Row contents: points, `dps_pct`, `ehp_pct`, `per_pt`, a short map `d` of the other reported outputs that changed, attributes now below their requirement as `[value, required]`, PoB2 requirement warnings that are new compared with the base, the guardrail barrier terms that changed (from `evaluate_outputs_objective_fast`), and `breaks`. `breaks` is true when the row adds a requirement warning, adds an attribute shortfall, or raises any barrier term. This is the Arcane Alchemy fix: the row shows `int [47, 54]`, the warning, and `terms.resource +0.07`.
- Caching: no new cache. One call evaluates the base and every patch or branch in a single `delta_with_options` batch against one loaded state. Between calls, `ensure_loaded_xml_fast` returns the cached load when the rendered XML is unchanged (`src/pob/supervisor.rs:154-173`); rendering costs 1 to 2 ms (an `eval` of the same file takes 1 to 2 ms end to end). The base row is recomputed in every batch for about 2 ms, which costs less than keeping a cache that can go stale.
- One implementation: patch application, cascade and legality move into `src/optimizer/what_if_patch.rs`. The UI's `eval_preview_sync` calls it and deletes its copy (ADR-0007). The UI keeps its own 11-key delta and baseline cache: its HUD shows five chips, and removing that cache would mean deleting the unit test at `src/ui/api_cache.rs:283`, which `AGENTS.md` forbids.
- CLI parity: add `poe2lab what-if`, because every other MCP tool has a CLI subcommand and the primitives invariant requires MCP and CLI `--json` parity.
- Engine tier: rows are Tier A deltas, like the UI preview and the optimizer's inner loop. The base build load is still checked for `APPLIED_STATE_MISMATCH` by `ensure_loaded_xml_fast`. The tool description tells the LLM to confirm a chosen change with `eval` or `audit` on a saved spec, which is Tier C (ADR-0003).
- Size budget (compact `structuredContent`): about 500 B for the header and base, plus about 400 B per patch row; no more than 16 KB for an explain table of up to 70 branches. A two-patch call stays under 1.5 KB. The pretty `content[0].text` is roughly 1.4 times that; spec 02 leaves the text format as it is.

### Library types and functions

`src/optimizer/what_if_patch.rs` (L3; re-export these public items from `src/optimizer/mod.rs`):

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttrChoice { Str, Dex, Int }

impl std::str::FromStr for AttrChoice { /* accepts str|strength|dex|dexterity|int|intelligence, any case; moved from src/ui/api_preview.rs:42-51 */ }
impl AttrChoice { pub fn pob2_name(self) -> &'static str /* "Strength" | "Dexterity" | "Intelligence" */ }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeAdd {
    pub id: u32,
    #[serde(default)]
    pub weapon_set: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribute: Option<AttrChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_effect_id: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NodePatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<NodeAdd>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalPolicy { Cascade, Reject }

pub struct PreparedPatch {
    pub candidate: BuildSpec,
    pub delta: DeltaOverride,
    pub cascade: Vec<u32>,
    pub validation: TreeValidationReport,
    pub target_ws: u8,
}

pub fn prepare_patch(
    graph: &PassiveGraph,
    base: &BuildSpec,
    milestone_ctx: &MilestoneContext,
    strict_ws_pool: bool,
    policy: RemovalPolicy,
    patch: &NodePatch,
) -> Result<PreparedPatch>;
```

`prepare_patch` does what `src/ui/api_preview.rs:104-182` and `:211-227` do today, moved rather than copied: build the remove set (including allocated nodes that an add re-allocates), strip removed ids from `nodes`, `weapon_set_1..3`, `attributes.*` and `variants`, push adds into the right list, record attribute and variant choices, and build the `DeltaNodeAdd` list. Target weapon set: if the adds touch exactly one non-zero weapon set, use it; otherwise `base.character.weapon_set.clamp(1, 3)`. `main_socket_group` comes from `primary_skill_group_for_ws`. With `RemovalPolicy::Cascade`, after applying the patch, loop up to 8 times: run `validate_tree_inferred`, collect `node_ids` from `DISCONNECTED_NODE` and `WEAPON_SET_PATH_VIOLATION` violations that are not in the patch's own adds, remove them the same way, and append them (sorted) to `cascade`; stop when none remain. Then validate once more for the final report. `delta` carries `add_nodes`, `remove_nodes` (the patch removals plus the cascade), `weapon_set: Some(target_ws)`, `main_socket_group` and `use_full_dps: Some(true)`, exactly the override the UI builds today (`src/ui/api_preview.rs:213-227`); request options stay with the caller. Callers compute point changes from `validation.budget`: the UI keeps its own formula (`src/ui/api_preview.rs:185-191`), and `what_if` reports `total_points_used` and `ascendancy_points_used` changes separately as `points` and `asc_points`.

`src/optimizer/what_if.rs` (L3):

```rust
#[derive(Debug, Clone, Default)]
pub struct WhatIfOptions {
    pub milestone: Option<String>,
    pub profile: Option<String>,
    pub strict_ws_pool: bool,
    pub patches: Vec<NodePatch>,
    pub explain: bool,
    pub max_branch_nodes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhatIfReport {
    pub input: String,
    pub milestone: String,
    pub profile: String,
    pub weapon_set: u8,
    pub base: WhatIfBase,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub patches: Vec<WhatIfRow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<WhatIfRow>,
    pub timings_ms: WhatIfTimings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhatIfBase {
    pub points: u32,
    pub points_cap: u32,
    pub asc_points: u32,
    pub full_dps: f64,
    pub total_ehp: f64,
    pub attrs: BTreeMap<String, [i64; 2]>,
    pub warnings: Vec<String>,
    pub terms: BTreeMap<String, f64>,
    pub feasible: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WhatIfRow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cascade: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    pub points: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub asc_points: i64,
    pub legal: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub violations: Vec<String>,
    pub dps_pct: f64,
    pub ehp_pct: f64,
    pub per_pt: f64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub d: BTreeMap<String, f64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub attrs: BTreeMap<String, [i64; 2]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub terms: BTreeMap<String, f64>,
    pub breaks: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WhatIfTimings { pub load: u64, pub delta: u64 }

pub fn what_if_with_supervisor(
    sup: &mut PobSupervisor,
    res: &AuditResources<'_>,
    input: ServiceInput<'_>,
    opts: &WhatIfOptions,
) -> Result<WhatIfReport>;

pub fn run_what_if_service(
    paths: &WorkspacePaths,
    input: &str,
    opts: &WhatIfOptions,
    boot_timeout: Duration,
    request_timeout: Duration,
) -> Result<WhatIfReport>;
```

`is_zero_i64` is a private `fn is_zero_i64(v: &i64) -> bool { *v == 0 }` in the same file. Attribute values and requirements are rounded to whole numbers; a missing requirement output (for example `ReqStr` on the shadow fixture) counts as 0.

`run_what_if_service` mirrors `run_supports_service` (`src/optimizer/services.rs:42-77`): it loads the input with `load_buildspec_input`, applies `apply_requested_milestone_if_needed`, loads the graph, db, keys, milestones, guardrails and starter profiles into an `AuditResources`, and calls `what_if_with_supervisor` inside `with_booted_supervisor`.

### Algorithm of `what_if_with_supervisor`

1. Resolve milestone and profile exactly as `run_audit` does (`src/guardrails/mod.rs:200-213`), then `floors = profile.survivability_for_milestone(milestone)`, `has_claimed_mana = spec_has_claimed_mana_sustain(spec, profile)`, `has_claimed_life = spec_has_claimed_life_sustain(spec, profile)`. Call `validate_objective_keys(res.keys)` once, then score with `keys_validated: true`.
2. Validate the base once with `validate_tree_inferred` to get `EngineTreeGrants` and the base budget. If the base tree itself is illegal, fail with the violations (`format_tree_violations`, `src/optimizer/greedy.rs:1415`); deltas against an illegal base mean nothing.
3. Render the base XML with `buildspec_to_xml(spec, milestone_ctx)` and `sup.ensure_loaded_xml_fast(&xml)`; record its time as `timings_ms.load` (0 ms on a cache hit).
4. Check the request before any engine work, in `what_if.rs` (not in `prepare_patch`, so the UI's accepted inputs do not change): an unknown node id, removing a node that is not allocated, removing the class or ascendancy start, a generic attribute node (`is_generic_attribute`, `src/tree/graph_types.rs:58`) added without `attribute`, the same id in a patch's `add` and `remove`, an empty patch, more than 32 patches, or neither `patches` nor `explain`. Each is an error naming the patch index and node id. Then prepare every patch with `prepare_patch(..., RemovalPolicy::Cascade, ...)`. `prepare_patch` itself only rejects what the UI rejects today: `weapon_set` above 3 and an unknown attribute name.
5. If `explain`, call `enumerate_removable_set0_branches(graph, spec, &grants, &BTreeSet::new(), max_branch_nodes)`. Each branch becomes a row with `root`, `remove = node_ids`, `points = -point_cost` and `legal: true` (the enumerator only returns branches that keep the tree connected).
6. Build one batch: one base override per distinct target weapon set (`weapon_set`, `main_socket_group` from `primary_skill_group_for_ws`, `use_full_dps: Some(true)`), then every patch override, then every branch override with the same fields as `eval_branch_removals` (`src/optimizer/greedy_support.rs:415-424`). Run `sup.delta_with_options(&batch, &objective_delta_opts(true, true))`; record `timings_ms.delta`.
7. Score every result, including the bases, with `evaluate_outputs_objective_fast(spec, profile, floors, keys, ObjectiveOutputs::from_delta(res), flags)`, where `clear_primary_dps_none` is `None` (the clear term then uses CombinedDPS, a documented approximation) and the sustain flags come from step 1.
8. Build each row against the base for its weapon set. `dps_pct` and `ehp_pct` are percentage changes of FullDPS and TotalEHP, rounded to 2 decimals (0 when the base value is 0; the absolute change then shows in `d`). `per_pt = (dps_pct + ehp_pct) / points` rounded to 2 decimals, and 0 when `points` is 0. `d` holds the changes larger than 0.05 in magnitude, rounded to 1 decimal, for Life, EnergyShield, Mana, ManaUnreserved, SpiritUnreserved, ManaRegenRecovery, LifeRegenRecovery, PhysicalMaximumHitTaken, FireMaximumHitTaken, ColdMaximumHitTaken, LightningMaximumHitTaken, ChaosMaximumHitTaken, FireResist, ColdResist, LightningResist, ChaosResist, Str, Dex and Int. `attrs` holds `str`, `dex` or `int` as `[value, required]` only when the value is below the requirement after the change. `warnings` holds the requirement warnings that are absent from the base row. `terms` holds `resist`, `max_hit`, `recovery`, `resource` and `clear` deltas larger than 0.0005, rounded to 3 decimals. `required` lists the ids in `spec.tree.required` that the row removes. `names` lists graph names (`src/tree/graph_types.rs:50`) of the notables and keystones among the added, removed and cascaded nodes; a branch with none gets its root's name. Illegal patch rows still carry numbers, with `legal: false` and `violations` as `"CODE [ids]"` strings, so the LLM can price a distant notable before paying for the path.
9. The base block reports the base row: budget points, FullDPS and TotalEHP rounded to 1 decimal, `attrs` for all three attributes as `[value, required]`, its warnings, its non-zero terms and `feasible`.

### MCP tool

`src/mcp/what_if.rs` holds `WhatIfToolArgs` (`#[serde(default, deny_unknown_fields)]`, with `char` renamed like `AuditToolArgs`), `pub(super) fn tool_definition() -> ToolDefinition`, and `pub(super) fn dispatch(ctx: &mut ToolExecutionContext<'_>, args: JsonValue) -> DispatchRes<CallToolResult>`. `dispatch` validates the arguments, resolves the target with `resolve_mcp_target(ctx.paths, a.spec, a.char, "spec", a.live)`, loads and applies the milestone like `execute_audit`, and runs `what_if_with_supervisor` inside `ctx.with_audit_resources(a.request_timeout_secs, ...)`.

Description (this text is what the LLM reads; keep it): "Test passive-tree changes on one build in one call, as Tier A PoB2 deltas against the loaded build. `patches`: each patch adds and/or removes nodes; removing a node also removes the nodes that only connected through it (listed in `cascade`). `explain: true` scores removing each removable main-tree branch, sorted by DPS% plus EHP% per point, lowest first. Each row gives points, dps_pct, ehp_pct, attributes now below requirement as [value, required], new PoB2 requirement warnings, guardrail barrier terms that changed, and breaks=true when a requirement or guardrail gets worse. Confirm a chosen change with eval or audit on a saved spec."

Input schema (`inputSchema`):

```json
{
  "type": "object",
  "additionalProperties": false,
  "properties": {
    "spec": { "type": "string", "minLength": 1, "description": "Path to spec/XML, inline PoB2 XML, or share code (omit to use char/active)." },
    "char": { "type": "string", "minLength": 1, "description": "Optional character slug under builds/<slug>/." },
    "live": { "type": "boolean", "default": false, "description": "Use the character's live.toml at its current milestone instead of spec.toml. Not allowed with spec." },
    "milestone": { "type": "string", "description": "Optional milestone checkpoint (act1..act6, early-maps, endgame)." },
    "profile": { "type": "string", "enum": ["balanced", "relaxed", "active"], "description": "Optional guardrail profile override." },
    "strict_ws_pool": { "type": "boolean", "default": false, "description": "Opt in to Rule 3 strict_ws_pool check." },
    "patches": {
      "type": "array",
      "maxItems": 32,
      "description": "Changes to test, each scored against the unchanged build.",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "properties": {
          "label": { "type": "string" },
          "add": {
            "type": "array",
            "items": {
              "type": "object",
              "additionalProperties": false,
              "required": ["id"],
              "properties": {
                "id": { "type": "integer", "minimum": 0 },
                "weapon_set": { "type": "integer", "minimum": 0, "maximum": 3, "default": 0 },
                "attribute": { "type": "string", "enum": ["str", "dex", "int"], "description": "Required for generic Attribute nodes." },
                "variant_effect_id": { "type": "integer", "minimum": 0 }
              }
            }
          },
          "remove": { "type": "array", "items": { "type": "integer", "minimum": 0 } }
        }
      }
    },
    "explain": { "type": "boolean", "default": false, "description": "Score removing every removable main-tree branch." },
    "max_branch_nodes": { "type": "integer", "minimum": 1, "maximum": 40, "default": 14, "description": "Largest branch explain mode considers." },
    "request_timeout_secs": { "type": "integer", "minimum": 1, "description": "Optional worker RPC timeout override (seconds)." }
  }
}
```

The `patches` property is a nested schema, so build it with a literal `json!` in `tool_definition()` instead of a `p_*` helper.

Example request:

```json
{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"what_if","arguments":{"spec":"/tmp/whatif/spec.toml","patches":[{"label":"drop Arcane Alchemy","remove":[46224]},{"label":"drop its travel node","remove":[49799]}]}}}
```

Expected `structuredContent` on the deadeye copy. Measured: FullDPS, TotalEHP, the attributes, the warning text and the `d` values. Computed by hand from the formulas, so check them when you build: the base `terms` (cold 60 and lightning 63 against the act6 floor of 70, giving (10 + 7) / 75; `profiles/guardrails.toml:112-123`), the row's `terms.resource` (Int shortfall 7 / 100), and `timings_ms`.

```json
{
  "input": "/tmp/whatif/spec.toml",
  "milestone": "act6",
  "profile": "balanced",
  "weapon_set": 1,
  "base": {
    "points": 85, "points_cap": 85, "asc_points": 4,
    "full_dps": 10701.2, "total_ehp": 7043.6,
    "attrs": { "dex": [129, 109], "int": [57, 54], "str": [122, 57] },
    "warnings": [],
    "terms": { "resist": 0.227 },
    "feasible": false
  },
  "patches": [
    {
      "label": "drop Arcane Alchemy", "remove": [46224], "names": ["Arcane Alchemy"],
      "points": -1, "legal": true, "dps_pct": 0.0, "ehp_pct": 0.0, "per_pt": 0.0,
      "d": { "Int": -10.0, "Mana": -20.0, "ManaRegenRecovery": -1.9, "ManaUnreserved": -20.0 },
      "attrs": { "int": [47, 54] },
      "warnings": ["You do not meet the Intelligence requirement of Windrunner Coat, Hawker's Jacket"],
      "terms": { "resource": 0.07 },
      "breaks": true
    },
    {
      "label": "drop its travel node", "remove": [49799], "cascade": [46224], "names": ["Arcane Alchemy"],
      "points": -2, "legal": true, "dps_pct": 0.0, "ehp_pct": 0.0, "per_pt": 0.0,
      "d": { "Int": -10.0, "Mana": -20.0, "ManaRegenRecovery": -1.9, "ManaUnreserved": -20.0 },
      "attrs": { "int": [47, 54] },
      "warnings": ["You do not meet the Intelligence requirement of Windrunner Coat, Hawker's Jacket"],
      "terms": { "resource": 0.07 },
      "breaks": true
    }
  ],
  "timings_ms": { "load": 0, "delta": 6 }
}
```

### CLI

`src/cli/what_if.rs` adds `Commands::WhatIf(what_if::WhatIfArgs)` to `src/cli/mod.rs` with the doc comment "Test passive node adds/removes or explain every removable branch as PoB2 Tier A deltas in one call". Flags: positional `spec` and `--char` (flatten `SpecTargetArgs`, as `src/cli/audit.rs:13-14` does), `--live`, `--milestone`, `--profile`, `--remove <ID>` (repeatable), `--add <ID[@WS][:str|dex|int][#VARIANT]>` (repeatable), `--explain`, `--max-branch-nodes <N>` (default 14), `StrictWsPoolArgs`, `WorkerTimeoutArgs`. The `--add` and `--remove` flags build one `NodePatch` (multi-patch calls are MCP-only). `--live` resolves with `resolve_live_spec_target` (`src/character/live.rs:40`). With `--json`, emit the `WhatIfReport`; otherwise print one line per row: `-1 pts  dps +0.00%  ehp +0.00%  int 47/54  warn 1  resource +0.070  BREAKS  Arcane Alchemy [46224]`.

### Edge cases

- Removing a node in `tree.required` is allowed; the row lists it in `required`. Explain rows include required nodes for the same reason: the LLM is asking why each pick is there.
- Removing a jewel socket removes the jewel's effect in the delta; the row lists the socket id. The optimizer's jewel bookkeeping (`apply_branch_removal`) is not needed because no spec is written.
- An add that does not connect is illegal (`DISCONNECTED_NODE` for an added id is never cascaded) and keeps its numbers. `points` counts only the listed nodes, so it understates the real cost of a distant notable; `legal: false` and the `DISCONNECTED_NODE` violation are the signal, and the tool description must not promise otherwise.
- `weapon_set: 3` without a third weapon set produces an illegal row with the validator's violation, not an error.
- XML and share-code inputs work, because `load_buildspec_input` yields a `BuildSpec` for every input format.
- Minion outputs are requested (`objective_delta_opts(true, true)`) so minion builds score correctly. Not verified: whether this adds payload for non-minion builds.
- A call with only `explain` on a tree with no removable branches returns `branches` empty and the base block.

## Out of scope

- Finding the path to a distant node; use `solve_tree` or `node` neighbors.
- Gem, item and config patches, although `DeltaOverride` supports `swap_gem` and `rep_item_raw`.
- Explaining weapon-set (Sets 1 to 3) and ascendancy branches; explain mode covers Set 0 main-tree branches, which is what the enumerator supports. Patches can still add or remove those nodes.
- Tier C confirmation of rows, paging, and top-N limits.
- Any change to the UI HUD, `web/`, or the UI's strict removal behavior.

## Build steps

1. Make room under the `src/mcp/tools.rs` ratchet (1675 of 1675 lines). If `src/mcp/schema.rs` does not exist yet (spec 02 does the same step), move `type Prop`, `tool_def` and the `p_*` helpers (`src/mcp/tools.rs:394-517`) into a new `src/mcp/schema.rs` with `pub(super)` visibility, mount it in `src/mcp/mod.rs`, import it in `tools.rs`, and run `make tighten-ratchets`. `tools/list` must not change: compare its bytes before and after with the `printf` pipe from Evidence (send `{"jsonrpc":"2.0","id":2,"method":"tools/list"}`), and `tests/mcp_tests.rs:228` must still pass.
2. Create `src/optimizer/what_if_patch.rs` with `AttrChoice`, `NodeAdd`, `NodePatch`, `RemovalPolicy`, `PreparedPatch` and `prepare_patch`. Move the code from `src/ui/api_preview.rs:42-51` (attribute parsing) and the patch, validation and override code from `:104-182` and `:211-227`; do not copy it. Mount both new modules in `src/optimizer/mod.rs` and re-export the public types.
3. Migrate the UI: in `eval_preview_sync`, map `EvalPreviewRequest` to one `NodePatch` (parse `PreviewAddNode.attribute` with `AttrChoice::from_str`, keeping the current `ApiError::BadRequest` message), call `prepare_patch(..., RemovalPolicy::Reject, ...)`, and use `prepared.validation`, `prepared.target_ws` and `prepared.delta`. Keep the `PreviewSpecKey` spec cache, the baseline cache, `EVAL_PREVIEW_OUTPUT_KEYS`, the points formula and the response shape. Delete `normalize_pob2_attr_choice` and the moved block. `src/ui/api_types.rs` keeps `PreviewAddNode` because it is the HTTP contract.
4. Create `src/optimizer/what_if.rs` with the report types, `what_if_with_supervisor` and `run_what_if_service`. Reuse `enumerate_removable_set0_branches`, `evaluate_outputs_objective_fast`, `objective_delta_opts`, `validate_objective_keys`, `spec_has_claimed_mana_sustain`, `spec_has_claimed_life_sustain`, `primary_skill_group_for_ws` and `format_tree_violations` as they are; none of them changes. Keep each new file under 450 lines.
5. Create `src/mcp/what_if.rs` (args, `tool_definition`, `dispatch`) and mount it in `src/mcp/mod.rs`. In `src/mcp/tools.rs` add `"what_if"` to `TOOL_NAMES` directly after `"audit"`, add `super::what_if::tool_definition()` at the same position in `build_tool_definitions`, add the arm `"what_if" => super::what_if::dispatch(ctx, args_value),` to `dispatch_tool`, and make `PROFILES` `pub(super)`. Change the tool count in `tests/mcp_tests.rs:251-256` from 19 to 20.
6. Create `src/cli/what_if.rs` and add `WhatIf` to `Commands` and to the `execute` match in `src/cli/mod.rs`.
7. Add the behavioral test below. In the existing parity test `mcp_pob_tools_match_cli_json_and_reuse_single_supervisor` (`tests/mcp_tests.rs:679`), add one `what_if` call with `{"spec": shadow_fixture, "patches": [{"remove": [31950]}]}` and assert it equals `run_cli_json(&["what-if", &shadow_fixture, "--remove", "31950"], false)` after `strip_ephemeral_fields(.., &["timings_ms"])`; the cli-mcp primitive requires that parity.
8. Run `scripts/strip-comments.py check HEAD`, `make tighten-ratchets` if any capped file shrank, then the gates.

## Verification

### Behavioral test

Add `mcp_what_if_cascades_removals_and_flags_requirement_breaks` to `tests/mcp_tests.rs`, using `StdioMcpClient` and `call_tool_json` like the tests around it (`tests/mcp_tests.rs:117-157`, which also checks that the text and `structuredContent` match):

1. `ensure_default_index_db()`, spawn and initialize the client, `let shadow = fixture_str("regress/shadow_infiltrator_endgame.toml")`.
2. Call `what_if` with `{"spec": shadow, "patches": [{"label": "drop int attribute", "remove": [31950]}], "explain": true}`.
3. On `patches[0]`, assert: `legal == true`, `cascade == [21080]`, `points == -2`, `dps_pct == 0.0`, `ehp_pct == 0.0`, `attrs.int == [156, 157]`, `warnings == ["You do not meet the Intelligence requirement of Fireball"]`, `breaks == true`, `terms.resource > 0`. Assert `base.attrs.int == [161, 157]`.
4. Find the `branches` row whose `remove` set equals {31950, 21080}; assert its `attrs`, `warnings`, `dps_pct` and `ehp_pct` equal the patch row's. Assert `per_pt` is non-decreasing down `branches`.
5. Call `what_if` again with only `{"spec": shadow, "patches": [{"remove": [31950]}]}` and assert `serde_json::to_vec(&result).len() < 1500`.

The values in step 3 come from a raw worker delta on the shadow fixture at `c75038b`: Int 161 to 156 against ReqInt 157, the Fireball warning, FullDPS 2115.63 and TotalEHP 10204.56 unchanged. The cascade [21080] and `points == -2` come from a graph reachability check over `data/poe2.db` edges (21080 is the only node that connects through 31950) and are not yet confirmed by `validate_tree_inferred`. If the validator disagrees, investigate before changing the assertion. This test fails for each plausible wrong implementation: requirement warnings left off as in the UI path (empty `warnings`); a raw non-cascading removal (`cascade` empty, `points == -1`); a row that reports only DPS and EHP, which here both read 0 and call the node free (missing `attrs` and `breaks`); explain rows computed differently from patch rows; and a descending or id-ordered sort.

### End-to-end check

Run on a copy, never on `builds/` itself. The deadeye numbers below describe the plan at `c75038b`; spec 06 rewrites that plan, so if it has changed, check the shape and rely on the shadow numbers.

```bash
mkdir -p /tmp/whatif && cp builds/deadeye-dogfood/spec.toml /tmp/whatif/spec.toml
target/release/poe2lab what-if /tmp/whatif/spec.toml --remove 46224 --json
target/release/poe2lab what-if /tmp/whatif/spec.toml --remove 49799 --json
target/release/poe2lab what-if /tmp/whatif/spec.toml --explain --json > /tmp/whatif/explain.json
```

Expected:

- `--remove 46224`: `points -1`, no `cascade`, `dps_pct 0.0`, `ehp_pct 0.0`, `attrs.int [47, 54]`, the Windrunner Coat / Hawker's Jacket warning, `d` containing Int -10, Mana -20, ManaUnreserved -20 and ManaRegenRecovery -1.9, `breaks true`, and `terms.resource` about +0.07 (computed, unverified). Base: FullDPS 10701.2, TotalEHP 7043.6, attrs str [122, 57], dex [129, 109], int [57, 54], 85/85 points.
- `--remove 49799`: `cascade [46224]`, `points -2`, every other field as for 46224.
- `--explain`: about 62 rows (62 is a Python estimate of cut branches up to 14 nodes; the enumerator's structural protections may drop a few). The rows {46224} and {49799, 46224} both have `per_pt 0.0` and `breaks true`, and they come before every row with a positive `per_pt`. The compact JSON is under 16 KB.
- Over MCP (use the `printf` pipe from Evidence with a `what_if` call after an `eval` of the same file): a two-patch call returns in under 50 ms with under 1.5 KB of `structuredContent`, and `explain` returns in under 0.5 s, against 13.15 s and 1.62 MB today. These timings are targets.
- Confirm one row at Tier C: write a copy of the spec without 46224 and run `target/release/poe2lab eval <copy> --json`; Int must read 47 and Mana 527, matching the row.
- UI unchanged: with the UI running, staging a removal that disconnects nodes still shows ILLEGAL, and a legal add still shows the same deltas (`tests/ui_e2e_tests.rs:726-800` covers this).

### Gates

`make check`, `make check-full`, `make promises`. `web/` does not change, so `make ui-smoke` is not required.

## Done when

- [ ] `tools/list` shows 20 tools, including `what_if` with the schema above, and `tests/mcp_tests.rs` asserts 20.
- [ ] `what_if` on the deadeye copy reports Arcane Alchemy with `attrs.int [47, 54]`, the requirement warning and `breaks true`, and reports 49799 with `cascade [46224]`.
- [ ] `poe2lab what-if --json` matches MCP `what_if` in the parity test.
- [ ] `eval_preview_sync` calls `prepare_patch`; its old patch code and `normalize_pob2_attr_choice` are gone, and the UI e2e and web tests pass unchanged.
- [ ] `mcp_what_if_cascades_removals_and_flags_requirement_breaks` failed before the change and passes after it.
- [ ] `make check`, `make check-full` and `make promises` pass; no ratchet went up.
- [ ] This spec file is deleted in the commit that lands the test (ADR-0001).

## Open questions

- Should `per_pt` weigh DPS% and EHP% equally? Recommended: yes for now. Both columns are in every row, so the LLM can re-rank for a DPS-first or tank-first goal.
- Should the UI HUD use cascade too (show "also removes N nodes" instead of ILLEGAL)? Recommended: yes, in a later UI spec with screenshots; this spec keeps the HUD unchanged.
- Should explain mode skip `tree.required` nodes as the optimizer does? Recommended: no. Show them with `required` set, because the owner is asking why each pick is there, pinned picks included.
- Should an illegal add (a notable with no path to it) return numbers? Recommended: yes, flagged `legal: false`, so the LLM can decide whether a distant notable is worth the path before asking `solve_tree` for one.
