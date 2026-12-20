# 03 Optimizer pick provenance

- Status: proposed, not started. Line references are at `c75038b`. At `5c5ed08`, `src/optimizer/types.rs` gained one import at `:22` (later lines move down 1) and `src/optimizer/mod.rs` gained `mod slot_priority` (the re-export list moves down 1); the other files this spec touches are unchanged.
- Depends on: nothing. Coordinates with spec 01 (`ObjectiveMetrics::barrier_term_changes` below replaces the `terms` arithmetic in spec 01's `what_if.rs`, whichever lands second migrates) and with specs 01 and 02 (`src/mcp/schema.rs`, created by whichever of 01, 02 or 03 lands first).
- Files touched: `build.rs` (new), `src/optimizer/greedy_report.rs` (new), `src/optimizer/provenance.rs` (new), `src/optimizer/provenance_read.rs` (new), `src/optimizer/greedy.rs`, `src/optimizer/objective.rs`, `src/optimizer/mod.rs`, `src/optimizer/types.rs`, `src/optimizer/stages.rs` (import path only), `src/optimizer/helpers.rs`, `src/optimizer/pipeline.rs`, `src/optimizer/solve.rs`, `src/cli/query.rs`, `src/mcp/tools.rs`, `src/mcp/schema.rs` (new unless 01 or 02 created it), `src/mcp/mod.rs`, `src/ui/tree_progression.rs`, `src/ui/tree_progression_types.rs`, `web/tree-hud.js`, `tests/milestone5_tests.rs`, `tests/mcp_tests.rs`, `docs/architecture/ratchets.yaml` (tighten only).
- Parallel with: 01, 02, 07, 08, 09. Build before 04 and 05, which extend the types defined here. Build 06 after this one.

## Goal

After `optimize` or `solve-tree`, the owner (in the passive tree tooltip) and an LLM (through `node --char` over CLI or MCP) can see why every allocated passive is in the plan: which stage put it there, the greedy step, tier and per-point gains at pick time, which barrier terms it reduced, which notable a path node leads to, how its attribute was chosen, plus the seed and the binary, PoB2 and skilltree revisions that produced the run. Edits made after the run are detected and shown as such.

## Evidence

Measured with `target/release/poe2lab` built at `c75038b`, on copies under `/tmp` (never on `builds/`). Other agents ran optimize jobs at the same time, so wall times are inflated.

```bash
cp builds/deadeye-dogfood/spec.toml /tmp/p03/deadeye.toml
target/release/poe2lab optimize /tmp/p03/deadeye.toml --json --out /tmp/p03/deadeye.opt.toml > /tmp/p03/deadeye.opt.json
target/release/poe2lab optimize /tmp/p03/deadeye.toml --seed 7 --exploration-noise 0.1 --json > /tmp/p03/deadeye.s7.json
```

- Deadeye seed 0: passed, FullDPS 8267.29, TotalEHP 7458.18, 33.5 s total (greedy 30.6 s, 13,565 Tier A deltas, 35 Tier C loads), 20 greedy steps, 130,242 B of pretty JSON. The reasons exist only in `greedy_fill.steps`; `/tmp/p03/deadeye.opt.toml` contains none of them, and its `[meta]` still carries the input's `seed`-less `author = "poe2lab"` and old description.
- The step list is a history, not an explanation of the final tree. Targets repeat after the LNS refine pass destroys and refills branches: Remorseless 44605 at steps 3 and 14, Short Shot 46296 at steps 9 and 15, Ricochet 41210 at steps 10, 16 and 19. Only the last step that added a node explains why it is in the final tree.
- The step record has no information about which barrier term a pick reduced. Step 2 of the seed 0 run is Pure Energy (2254): tier 4, barrier 0.0762 per point, 0 DPS per point, 50.3 EHP per point, 6 points. Only by diffing the metrics of steps 1 and 2 by hand can you see it closed shortfalls of Str 15, Dex 5 and Int 12 and cut max hit 0.137 and resource 0.32. In the seed 7 run, step 3 is Staunching (37408), cost 2, tier 4, barrier 0.0331 per point, 0 DPS, 23.9 EHP per point; the hand diff shows its only attribute effect was closing a 5-point Str shortfall. After the attribute stage that run ends with Str 132 against 57 required, so the reason is gone and nothing records that.
- Path nodes: in the seed 0 tree, Pure Energy is not a leaf. Removing it also disconnects 14666 and Dampening Shield 9642, so 2254 is also a travel node for another notable. A reason must say what a node leads to in the final tree, not only what it was added for.
- No run identity is recorded anywhere a later reader can find it: the spec has no seed, no binary revision and no upstream revisions. The report has `seed` and `upstream`, and there is no binary revision at all: no `build.rs`, and `env!` is only used for `CARGO_PKG_VERSION` (`src/main.rs:14`, `src/mcp/server.rs:22`).
- A Python prototype of the record below, built from those reports (cut-set `serves` computed over `data/poe2.db` edges, capped at 4 ids):

| Run | Entries | Kinds | Compact | Pretty |
|---|---|---|---|---|
| Warrior required-only, test options (46 points) | 46 | 12 greedy, 27 travel, 5 backbone, 2 required | 5,477 B (uncapped `serves`) | 9,648 B |
| Deadeye seed 0 (85 points) | 92 | 12 greedy, 54 travel, 19 required, 4 ascendancy, 3 quest | 9,378 B | 15,399 B |
| Shadow endgame fixture with `--allow-unverified` (115 points) | 135 | 23 greedy, 80 travel, 11 backbone, 9 quest, 7 ascendancy, 2 required, 3 weapon-set split | 14,364 B | 24,053 B |

The three shadow nodes the prototype could not explain (2446, 36302, 47307) are nodes the weapon-set split added to WS2; the design gives them their own kind.

## Current behavior

- Pipeline: `optimize_spec_with_supervisor` (`src/optimizer/pipeline.rs:24-196`) calls `run_tree_pipeline_stages` (`src/optimizer/stages.rs:144-394`): preflight, ascendancy (`:243`), Steiner backbone (`:247-263`), `greedy_fill` (`:291`), `solve_attributes` (`:309`), weapon-set split (`:324-361`, with a second `solve_attributes` at `:343-358` when the split added generic attribute nodes), then `finalize_allocation_order` (`:364-371`). Back in `pipeline.rs` it runs the anoint stage (`:95-131`, applying the top anoint to the amulet at `:112-128` when `apply_top_anoint`), the final Tier C audit (`:137-159`, `run_final_audit_stage`, `src/optimizer/finalize.rs:57-253`, which may re-solve attributes jointly with starter gear at `:87-146`), writes the spec (`:164`) and builds `OptimizeReport` (`:167-195`). `solve_tree_with_supervisor` (`src/optimizer/solve.rs:21-112`) shares the stages and writes at `:85-86`.
- Writing: `write_optional_buildspec` (`src/optimizer/helpers.rs:50-59`) writes only the spec, through `write_buildspec_file` (`:30-48`, pretty TOML or JSON by extension).
- Greedy trace: `GreedyStepRecord` (`src/optimizer/greedy.rs:335-353`) holds step, target id, name and kind, `added_nodes`, `point_cost`, `benchmark_socket_id`, `priority_tier`, the three per-point gains, `cumulative_main_points` and `metrics` (the metrics after the step). It is pushed at `src/optimizer/greedy.rs:1225-1239`, after `state.base_metrics` has already been overwritten with the post-step metrics (`:1181-1223`), so the pre-step metrics are lost. `refine_tree_lns` (`src/optimizer/greedy_refine.rs:141-318`) clones `state.steps` into trial states and keeps appending, so destroyed picks stay in the list. `GreedyFillResult` (`src/optimizer/greedy.rs:354-371`) carries the steps, the greedy-stage spec and `allocation_order`.
- Tiers (`classify_candidate_tier`, `src/optimizer/greedy_search.rs:34-64`): with a feasible base, 4 means DPS gain, 2 means EHP gain at no DPS loss, 0 otherwise. With an infeasible base, 5 means the pick makes the build feasible, 4 means a barrier cut above the threshold, 3 means DPS gain without raising the barrier, 1 means a small EHP or barrier gain, 0 otherwise. So tier 4 is a barrier pick when `barrier_reduction_per_point > 0` and a DPS pick when it is 0.
- Barrier terms: `ObjectiveMetrics` (`src/optimizer/objective.rs:20-44`) has `resist_deficit`, `max_hit_deficit`, `recovery_deficit`, `resource_deficit`, `clear_dps_deficit` (summed into `barrier_violation` at `:322-323`) and the raw attribute shortfalls `str_deficit`, `dex_deficit`, `int_deficit` (`:259-266`; they enter `resource_deficit` as shortfall/100 when `require_attributes_met`).
- Other stage records: `SteinerBackbone` (`src/tree/steiner.rs:105-132`) has `main_nodes` and `required_main_terminals`; `AscendancyStageReport` (`src/optimizer/types.rs:113-131`) has `mode` and `selected_nodes`; `WeaponSetSplitMove` (`src/tree/weapon_set/types.rs:122-142`) has `round`, `moved_to_ws`, `moved_nodes`, `added_to_ws`, `added_nodes` and `net_dps_gain_pct`; `AnointRecommendation` (`src/optimizer/anoint.rs:98-123`) has `rank`, `node_id`, `name`, `full_dps` and `total_ehp` as `MetricDelta` (`src/copilot/item_eval.rs:61-70`, with `pct`).
- Run identity available today: `OptimizeReport.seed`, `.upstream` (`UpstreamPins`, `src/config.rs:29-34`: `pob2_rev`, `skilltree_rev`, `luajit_rev`, `luautf8_rev`) and `.worker` (`HelloFrame` with `pob2_version` and `tree_version`). Timestamps come from `crate::config::utc_now_iso8601` (`src/config.rs:251`).
- Readers: `poe2lab node` (`src/cli/query.rs:39-51` args, `:70-76` run, `:128` pretty printer) and MCP `node` (`NodeToolArgs` `src/mcp/tools.rs:166-175`, definition `:623-637`, dispatch `:1048-1055`) return `NodeInspection` (`src/db/query_types.rs:215-245`) from the index DB and know nothing about any spec. `tests/mcp_tests.rs:461-464` checks MCP and CLI `node` parity.
- UI: the tooltip (`buildNodeTooltipHtml`, `web/tree-hud.js:93-189`) prints a Progression section from `alloc.progStep` (`:153-163`). Steps come from `overview.tree_progression.steps`, built by `build_tree_progression_sync` (`src/ui/tree_progression.rs:41`) from the planned `spec.toml` and `char_dir`; the step type is `TreeProgressionStep` (`src/ui/tree_progression_types.rs:36-62`, built literally at `:129`). The overview cache key includes `sibling_overrides_sig` (`src/ui/api_pool.rs:192-226`), which hashes every `.toml` and `.json` file in the character dir except `character.toml`, `spec.toml` and `live.toml`, so a new `spec.provenance.json` invalidates the cache with no extra code.
- Who writes trees: `optimize --out` and `solve-tree --out` (CLI and MCP `out`) write any path, usually `builds/<slug>/spec.toml`. The UI never writes `spec.toml`: What-If apply posts to `/live/tree` (`web/tree-canvas.js:372`, `src/ui/live_routes.rs:90`) and live capture writes `live.toml` (`persist_live_spec`, `src/ui/live_ops.rs:49`). People and agents edit `spec.toml` by hand.
- Ratchets (`docs/architecture/ratchets.yaml`): `src/optimizer/greedy.rs` 1568 of 1568, `src/mcp/tools.rs` 1675 of 1675, `src/cli/optimize.rs` 802 of 802; every other file is capped at 450 (`src/optimizer/stages.rs` 394, `pipeline.rs` 224, `solve.rs` 140, `types.rs` 379, `objective.rs` 366, `helpers.rs` 348, `src/cli/query.rs` 264, `src/ui/tree_progression.rs` 413, `src/ui/tree_progression_types.rs` 295, `web/tree-hud.js` 295). Layers: `optimizer`, `character` L3; `cli`, `mcp`, `ui` L4.

## Design

### Decisions

- Where it lives: a sidecar file next to the written spec, `<out path with its extension replaced by provenance.json>`; `builds/<slug>/spec.toml` gets `builds/<slug>/spec.provenance.json`. Not inside the spec: the record is 9 to 15 KB pretty for an 85 to 115 point tree, which would double or triple `spec.toml`, and every LLM that reads a spec would pay for it (the owner's measured spend is dominated by re-reading context). It is machine-written and machine-read, so JSON. The same record is also returned as `provenance` in `OptimizeReport` and `SolveTreeReport`, so MCP callers without `out` get it too.
- One source of truth for staleness: the sidecar's `nodes` map lists every allocated node with its weapon set and attribute choice, which is exactly the tree it describes. Readers compare it with the spec they read. No hash, no hooks in other writers: a hand edit, a snapshot restore or a later `optimize` to another path all show up as differences, and a later `optimize --out` to the same path rewrites the sidecar.
- What is recorded per node is fixed at write time; only the comparison with the current spec happens at read time. Nodes added after the run get no fabricated reason.
- Greedy reasons use the last step that added the node (LNS destroys and re-adds), and record the barrier and attribute-shortfall changes the step caused. That requires the pre-step metrics, so `GreedyStepRecord` gains `terms`, computed where the step is committed.
- Path nodes get `serves`: the notables, keystones, jewel sockets and required nodes that disconnect from the class start when the node is removed from the final tree, capped at 4 ids (`serves_count` beyond that). That is what answers "what is 49799 for?".
- Binary revision: a new `build.rs` embeds `git rev-parse --short=12 HEAD`, with `-dirty` when `src`, `Cargo.toml` or `Cargo.lock` have uncommitted changes, as `POE2LAB_GIT_REV`; `unknown` when git is unavailable. It is compile-time, so it names the code that ran, not the current checkout.
- Readers: `node` gains `--spec`/`--char` (CLI) and `spec`/`char` (MCP) and then returns a `provenance` block for that node; without them `node` is unchanged. `eval` and `audit` do not show provenance (spec 02 is shrinking them, and provenance is per node). Spec 01's `what_if` rows do not embed it either: 01 budgets 16 KB for 70 explain rows and its rows already carry `names`, so the LLM asks `node <id> --char` for the rows it cares about. The UI shows a `Why:` line under Progression in the tooltip, from a `why` string on each progression step.
- All human-readable text is produced once in Rust (`why` strings), so the CLI, MCP and UI agree; JavaScript only escapes and prints it.
- Size budget: at most 16 KB compact and 28 KB pretty for 140 entries (a 120-point tree plus quest, ascendancy and weapon-set nodes); a single `node` provenance block at most 1.5 KB.

### Types

`src/optimizer/greedy_report.rs` (new). Move `GreedyStepRecord` and `GreedyFillResult` here unchanged from `src/optimizer/greedy.rs:335-371`, then add one field to `GreedyStepRecord`:

```rust
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub terms: BTreeMap<String, f64>,
```

`src/optimizer/objective.rs`, new inherent methods on `ObjectiveMetrics` (spec 01's `what_if` row `terms` must use the first one):

```rust
impl ObjectiveMetrics {
    pub fn barrier_term_changes(&self, after: &ObjectiveMetrics) -> BTreeMap<String, f64>;
    pub fn attribute_shortfall_changes(&self, after: &ObjectiveMetrics) -> BTreeMap<String, f64>;
}
```

`barrier_term_changes` returns `after - self` for `resist`, `max_hit`, `recovery`, `resource` and `clear` (from the `*_deficit` fields), keeping changes whose magnitude exceeds 0.0005, rounded to 3 decimals. `attribute_shortfall_changes` returns `after - self` of `str_deficit`, `dex_deficit` and `int_deficit` as `str`, `dex`, `int`, keeping changes of magnitude 1 or more, rounded to whole numbers. Negative means the pick reduced that shortfall. `GreedyStepRecord.terms` is the union of both maps.

`src/optimizer/provenance.rs` (new, L3):

```rust
pub const PROVENANCE_SCHEMA: u32 = 1;
pub const POE2LAB_GIT_REV: &str = env!("POE2LAB_GIT_REV");

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PickProvenance {
    pub schema: u32,
    pub run: ProvenanceRun,
    pub nodes: BTreeMap<u32, NodeReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunTool { Optimize, SolveTree }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProvenanceRun {
    pub tool: RunTool,
    pub created_at: String,
    pub input: String,
    pub seed: u64,
    pub exploration_noise: f64,
    pub profile: String,
    pub milestone: String,
    pub poe2lab_rev: String,
    pub upstream: UpstreamPins,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pob2_version: Option<String>,
    pub options: RunOptions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit: Option<RunAudit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anoint: Option<AnointPick>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunOptions {
    pub extra_required: Vec<u32>,
    pub blocked_nodes: Vec<u32>,
    pub ascendancy_mode: AscendancyMode,
    pub max_bundle_cost: u32,
    pub max_candidates_per_step: Option<usize>,
    pub max_main_points: Option<u32>,
    pub allow_keystones: bool,
    pub fill_remaining_small_nodes: bool,
    pub benchmark_jewel: Option<String>,
    pub strict_ws_pool: bool,
    pub allow_unverified: bool,
    pub run_weapon_set_split: bool,
    pub apply_top_anoint: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunAudit {
    pub passed: bool,
    pub audit_passed: bool,
    pub clear_dps_floor_met: bool,
    pub clear_dps: f64,
    pub clear_dps_floor: f64,
    pub full_dps: f64,
    pub total_ehp: f64,
    pub points: u32,
    pub points_cap: u32,
    pub errors: Vec<RunAuditError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunAuditError { pub pass: u8, pub code: String, pub count: u32 }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnointPick { pub node_id: u32, pub name: String, pub rank: usize, pub full_dps_pct: Option<f64>, pub total_ehp_pct: Option<f64> }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonKind { Required, Quest, Ascendancy, Backbone, Greedy, Travel, WsSplit, Unexplained }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttributeBy { Plan, Default, Greedy, Attributes, StarterReconcile }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerPointGains { pub barrier: f64, pub dps: f64, pub ehp: f64 }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WsMove { pub round: usize, pub to_ws: u8, pub net_dps_gain_pct: f64 }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeReason {
    pub name: String,
    pub kind: ReasonKind,
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub weapon_set: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_kind: Option<CandidateTargetKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_pt: Option<PerPointGains>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub terms: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub serves: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serves_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribute: Option<AttributeChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribute_by: Option<AttributeBy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ws_move: Option<WsMove>,
}
```

`AttributeChoice` is `crate::pob::AttributeChoice`; check that it serializes as `"str"`, `"dex"`, `"int"` (it has `as_str()`; if its serde form is the PoB2 name, store `attribute` as `String` from `as_str()` instead, without adding a serde alias). `is_zero_u8` is a private helper in the file. JSON object keys of `nodes` are the node ids as strings (serde_json does this for `u32` map keys).

Fields per kind (all others absent):

| Kind | When | Fields |
|---|---|---|
| `required` | in the input `tree.required` (`source: "spec"`) or `--required`/`extra_required` (`source: "cli"`) | `serves`/`serves_count` for non-notables, `attribute`, `attribute_by` |
| `quest` | main-tree `is_free` node (quest reward passives kept by `c75038b`) | none |
| `ascendancy` | node with `ascendancy_id` | `source`: `"from_spec"` or `"enumerate"` (from `AscendancyStageReport.mode`) |
| `ws_split` | in a weapon-set split move's `added_nodes` and allocated in that set | `weapon_set`, `ws_move` (round, `added_to_ws`, `net_dps_gain_pct`), `attribute`, `attribute_by` |
| `greedy` | target of the last greedy step whose `added_nodes` contain it | `step`, `target_kind`, `tier`, `cost`, `per_pt`, `terms`, plus `weapon_set` and `ws_move` if the split moved it |
| `travel` | non-target node of that last step | `step`, `target`, `serves`/`serves_count`, `attribute`, `attribute_by`, `weapon_set`, `ws_move` |
| `backbone` | in `SteinerBackbone.main_nodes` and not explained above | `serves`/`serves_count`, `attribute`, `attribute_by` |
| `unexplained` | none of the above | none |

Classification order is the table order: ascendancy, required, quest, ws_split, greedy/travel, backbone, unexplained. Greedy comes before backbone because LNS may destroy a backbone path node and greedy re-adds it later.

`attribute_by` for generic attribute nodes, comparing the node's choice across specs: `starter_reconcile` when the final spec differs from the attribute-stage spec (`AttributeSolverResult.spec`; the joint reconcile in `src/optimizer/finalize.rs:87-146` changed it); else `attributes` when the attribute-stage spec differs from `GreedyFillResult.spec`; else `greedy` when a greedy step added the node; else `plan` when the input spec had the same choice; else `default` (class default from `normalize_tree_attributes`).

### Builder

```rust
pub(super) struct ProvenanceInputs<'a> {
    pub graph: &'a PassiveGraph,
    pub run: ProvenanceRun,
    pub base_spec: &'a BuildSpec,
    pub extra_required: &'a [u32],
    pub ascendancy: &'a AscendancyStageReport,
    pub backbone: &'a SteinerBackbone,
    pub greedy_fill: Option<&'a GreedyFillResult>,
    pub attributes: Option<&'a AttributeSolverResult>,
    pub weapon_set_split: Option<&'a WeaponSetSplitReport>,
    pub final_spec: &'a BuildSpec,
    pub strict_ws_pool: bool,
}

pub(super) fn build_pick_provenance(inp: ProvenanceInputs<'_>) -> PickProvenance;

pub(super) fn provenance_run(
    tool: RunTool,
    input: &str,
    header: &TreeStagesHeader,
    cfg: &TreeStagesConfig<'_>,
    apply_top_anoint: bool,
) -> ProvenanceRun;

impl RunAudit {
    pub(super) fn from_final(outcome: &FinalAuditOutcome) -> Self;
}
```

- Allocated set: `final_spec.tree.nodes` plus `weapon_set_1..3`; `weapon_set` is 1 to 3 for nodes in those lists.
- `serves`: build the Set-0 main set exactly as `enumerate_removable_set0_branches` does (`src/optimizer/greedy_support.rs:300-325`: non-ascendancy, non-start, non-blighted, not in a weapon set), roots from `graph.main_roots(class_start, &grants.alternate_class_start_nodes)` with `EngineTreeGrants::infer_from_tree_with_strict(graph, final_spec, strict_ws_pool)`. For each node that is not a notable, keystone or jewel socket, `collect_connected_subset(graph, &roots, &(set0 minus node))` (`src/optimizer/greedy_fast.rs:249`) and take the disconnected nodes that are notables, keystones, jewel sockets or required. Store up to 4 ids ascending in `serves`; beyond 4 store only `serves_count`. Cost: one BFS per node, under 5 ms for 140 nodes.
- `name`: `graph.resolve_node_ref(id, Some(class), asc)` name, falling back to `graph.node(id)` name (class overrides rename some nodes).
- `RunAudit::from_final`: `passed`, `audit_passed`, `clear_dps_floor_met` from `FinalAuditOutcome` (`src/optimizer/finalize.rs:46-55`); `clear_dps`, `clear_dps_floor`, `full_dps` (`boss_full_dps`), `total_ehp` from `objective.final_metrics`, rounded to 1 decimal; `points`/`points_cap` from `final_audit.tree_legality.budget.total_points_used`/`total_points_cap`; `errors` groups `final_audit.findings` with severity error by `(pass, code)` in report order.
- `provenance_run` fills `created_at` from `utc_now_iso8601()`, `poe2lab_rev` from `POE2LAB_GIT_REV`, `upstream` and `pob2_version` (`worker_hello.pob2_version`) from the header, and `options` from `TreeStagesConfig` (`src/optimizer/stages.rs:32-54`); `audit` and `anoint` start as `None`.

### Sidecar file and reading

`src/optimizer/provenance_read.rs` (new, L3):

```rust
pub fn provenance_path_for(spec_path: &Path) -> PathBuf;
pub fn write_pick_provenance(spec_path: &Path, prov: &PickProvenance) -> Result<PathBuf>;
pub fn read_pick_provenance(spec_path: &Path) -> Result<Option<PickProvenance>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceStatus { Recorded, AddedAfterRun, RemovedAfterRun, NotAllocated, NoProvenance }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunSummary { pub tool: RunTool, pub created_at: String, pub seed: u64, pub exploration_noise: f64, pub profile: String, pub milestone: String, pub poe2lab_rev: String, pub pob2_rev: String, pub skilltree_rev: String, pub passed: Option<bool> }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeProvenanceView {
    pub file: String,
    pub status: ProvenanceStatus,
    pub tree_changed: bool,
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<NodeReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunSummary>,
}

pub fn node_provenance_view(file: &Path, prov: Option<&PickProvenance>, graph: &PassiveGraph, spec: &BuildSpec, node_id: u32) -> NodeProvenanceView;
pub fn plan_why_map(prov: &PickProvenance, graph: &PassiveGraph, spec: &BuildSpec) -> BTreeMap<u32, String>;

#[derive(Debug, Clone, Serialize)]
pub struct NodeReport {
    #[serde(flatten)]
    pub node: NodeInspection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<NodeProvenanceView>,
}

pub fn node_report(paths: &WorkspacePaths, node: NodeInspection, spec: Option<&str>, char_slug: Option<&str>) -> Result<NodeReport>;
```

- `provenance_path_for`: `spec_path.with_extension("provenance.json")` (`spec.toml` gives `spec.provenance.json`, `plan.json` gives `plan.provenance.json`). `write_pick_provenance` writes `serde_json::to_string_pretty` with `fs::write`, like `write_buildspec_file`. `read_pick_provenance` returns `Ok(None)` when the file does not exist, an error naming the file when it does not parse or `schema` is not 1.
- `tree_changed` is true when the allocated set, any node's weapon set or any generic node's attribute choice in `spec` differs from `prov.nodes`.
- Status per node: allocated and recorded gives `recorded`; allocated and not recorded gives `added_after_run`; recorded and not allocated gives `removed_after_run`; neither gives `not_allocated`; `prov` is `None` gives `no_provenance`. When `run.anoint` names the node, the view says so in `why` whatever the status.
- `node_report` returns `provenance: None` when both `spec` and `char_slug` are `None`, so plain `node` output is unchanged. Otherwise it resolves the target with `crate::character::resolve_spec_target(paths, spec, char_slug)` (`src/character/store.rs:345`), requires a `.toml` or `.json` file (an XML or share-code input is an error: "provenance needs a spec file"), loads it with `BuildSpec::from_file` without milestone overrides, loads the graph with `PassiveGraph::load_cached_from_workspace(paths)`, and builds the view. CLI and MCP both call it, which keeps them in JSON parity.

`why` strings, produced only in `provenance_read.rs` (names from the graph; numbers rounded as shown; no em dashes):

| Case | Text |
|---|---|
| required | `Required by the plan (tree.required)` or `Required by --required` |
| quest | `Free quest reward passive` |
| ascendancy | `Ascendancy node kept from the plan` or `Ascendancy node chosen by enumeration` |
| backbone | `Path to required <names of serves>` or `Trunk path to <serves_count> planned nodes` |
| greedy, tier 4 and barrier > 0, tier 5 or tier 1 | `Greedy step <n>, guardrail pick: barrier -<b>/pt (<terms>); <dps> DPS/pt, <ehp> EHP/pt; <cost> pts` (tier 5 says `made the build pass the guardrails`) |
| greedy, tier 4 and barrier 0, or tier 3 | `Greedy step <n>, DPS pick: +<dps> DPS/pt, <ehp> EHP/pt; <cost> pts` |
| greedy, tier 2 | `Greedy step <n>, EHP pick: +<ehp> EHP/pt; <cost> pts` |
| travel | `Path to <target name> (greedy step <n>)`, plus ` (target later removed)` when the target is not allocated, plus `; leads to <serves names>` when `serves` lists anything besides the target |
| ws_split | `Added to WS<k> by the weapon-set split (round <r>, <pct> DPS)` |
| unexplained | `No recorded reason` |
| suffix, attribute node | ` · +5 <Str|Dex|Int> (<plan choice|class default|chosen when added|attribute stage|starter-gear reconcile>)` |
| suffix, ws_move | ` · moved to WS<k> by the split (round <r>, <pct> DPS)` |
| added_after_run | `Added after the <tool> run (hand edit or another tool)` |
| removed_after_run | `Removed after the run; it was: <recorded text>` |
| recorded, attribute changed since | recorded text plus ` (attribute changed to <X> after the run)` |
| no_provenance | `No provenance file next to this spec (it was not written by optimize --out or solve-tree --out)` |

`<terms>` lists attribute shortfall changes first (`Str short -5`), then barrier terms (`max hit -0.016`, `resource -0.05`). Example, Staunching in the seed 7 deadeye run: `Greedy step 3, guardrail pick: barrier -0.033/pt (Str short -5, max hit -0.016, resource -0.05); +0 DPS/pt, +24 EHP/pt; 2 pts`.

### Sidecar example

Abbreviated, values from the prototype on the deadeye seed 0 run (the `terms` were computed from consecutive step metrics; the built version captures the real pre-step metrics and can differ after LNS rounds):

```json
{
  "schema": 1,
  "run": {
    "tool": "optimize",
    "created_at": "2026-12-20T12:08:12Z",
    "input": "/tmp/p03/deadeye.toml",
    "seed": 0,
    "exploration_noise": 0.0,
    "profile": "balanced",
    "milestone": "act6",
    "poe2lab_rev": "c75038b1307f",
    "upstream": { "pob2_rev": "ce38506610c879247e771e0ff37223e1bd9ace59", "skilltree_rev": "73854d1d3484e99dac5a4f82f3b6e0ab9ee45c18", "luajit_rev": "2460b3ff93a1c955de3d62cfc825de7d68dc272e", "luautf8_rev": "1bb70d45208d4033dcc75efee968be70534dd3ab" },
    "pob2_version": "0.26.0",
    "options": { "extra_required": [], "blocked_nodes": [], "ascendancy_mode": "from_spec", "max_bundle_cost": 10, "max_candidates_per_step": null, "max_main_points": null, "allow_keystones": true, "fill_remaining_small_nodes": true, "benchmark_jewel": null, "strict_ws_pool": false, "allow_unverified": false, "run_weapon_set_split": true, "apply_top_anoint": false },
    "audit": { "passed": true, "audit_passed": true, "clear_dps_floor_met": true, "clear_dps": 8267.3, "clear_dps_floor": 0.0, "full_dps": 8267.3, "total_ehp": 7458.2, "points": 85, "points_cap": 85, "errors": [] }
  },
  "nodes": {
    "2254": { "name": "Pure Energy", "kind": "greedy", "step": 2, "target_kind": "notable", "tier": 4, "cost": 6, "per_pt": { "barrier": 0.0762, "dps": 0.0, "ehp": 50.3 }, "terms": { "dex": -5.0, "int": -12.0, "max_hit": -0.137, "resource": -0.32, "str": -15.0 } },
    "60685": { "name": "Attribute", "kind": "travel", "step": 2, "target": 2254, "serves": [2254, 9642], "attribute": "str", "attribute_by": "attributes" },
    "14666": { "name": "Stun and Ailment Threshold from Energy Shield", "kind": "travel", "step": 7, "target": 9642, "serves": [9642] },
    "4914": { "name": "Deep Chalice", "kind": "greedy", "step": 6, "target_kind": "notable", "tier": 4, "cost": 11, "per_pt": { "barrier": 0.0182, "dps": 0.0, "ehp": 40.0 }, "terms": { "resist": -0.2 } },
    "46296": { "name": "Short Shot", "kind": "greedy", "step": 15, "target_kind": "notable", "tier": 4, "cost": 3, "per_pt": { "barrier": 0.0, "dps": 223.3, "ehp": 0.0 } },
    "35987": { "name": "Blur", "kind": "required", "source": "spec" },
    "1140": { "name": "Attribute", "kind": "required", "source": "spec", "serves_count": 12, "attribute": "dex", "attribute_by": "starter_reconcile" },
    "14354": { "name": "Gemrot Skull", "kind": "quest" },
    "42416": { "name": "Projectile Proximity Specialisation", "kind": "ascendancy", "source": "from_spec" }
  }
}
```

`poe2lab node 2254 --char deadeye-dogfood --json` then adds to the usual node JSON:

```json
"provenance": {
  "file": "builds/deadeye-dogfood/spec.provenance.json",
  "status": "recorded",
  "tree_changed": false,
  "why": "Greedy step 2, guardrail pick: barrier -0.076/pt (Str short -15, Dex short -5, Int short -12, max hit -0.137, resource -0.32); +0 DPS/pt, +50 EHP/pt; 6 pts",
  "reason": { "name": "Pure Energy", "kind": "greedy", "step": 2, "target_kind": "notable", "tier": 4, "cost": 6, "per_pt": { "barrier": 0.0762, "dps": 0.0, "ehp": 50.3 }, "terms": { "dex": -5.0, "int": -12.0, "max_hit": -0.137, "resource": -0.32, "str": -15.0 } },
  "run": { "tool": "optimize", "created_at": "2026-12-20T12:08:12Z", "seed": 0, "exploration_noise": 0.0, "profile": "balanced", "milestone": "act6", "poe2lab_rev": "c75038b1307f", "pob2_rev": "ce38506610c879247e771e0ff37223e1bd9ace59", "skilltree_rev": "73854d1d3484e99dac5a4f82f3b6e0ab9ee45c18", "passed": true }
}
```

### Interfaces

- `OptimizeReport` and `SolveTreeReport` (`src/optimizer/types.rs:307-353`, `:211-243`) gain `#[serde(default, skip_serializing_if = "Option::is_none")] pub provenance: Option<PickProvenance>`, `None` only for aborted runs.
- `write_optional_buildspec` (`src/optimizer/helpers.rs:50-59`) becomes `write_optional_outputs(spec: &BuildSpec, provenance: Option<&PickProvenance>, out: Option<&Path>) -> Result<Option<String>>`, which writes the spec and, when `provenance` is `Some`, the sidecar. Both callers migrate; the old name is deleted.
- CLI: `NodeArgs` (`src/cli/query.rs:39-51`) gains `/// Spec file whose optimizer provenance explains this node` `#[arg(long)] pub spec: Option<String>` and `/// Character slug; reads builds/<slug>/spec.toml and its provenance` `#[arg(long = "char")] pub char_slug: Option<String>`. `run_node` calls `node_report` and emits the `NodeReport`; `print_node_pretty` takes the `NodeReport` and, when `provenance` is present, prints `  why:        <why>` and, when `run` is present, `  run:        <tool> seed <seed>, <milestone> <profile>, <PASS|FAIL|not audited>; poe2lab <rev>, pob2 <12 chars>, skilltree <12 chars>`. The pretty output omits `created_at` (the owner reads times in ET; JSON keeps UTC).
- MCP `node`: `NodeToolArgs` gains `#[serde(default)] spec: Option<String>` and `#[serde(default, rename = "char")] char_slug: Option<String>`; the dispatch rejects both together with `invalid_arg` ("cannot specify both 'spec' and 'char'"), validates the slug with `validate_slug_opt`, and returns `node_report(ctx.paths, inspection, spec, char)`. Add to its definition `p_str("spec", "Optional spec file; adds why the optimizer picked this node, from <spec>.provenance.json.")` and `p_str("char", "Optional character slug; reads builds/<slug>/spec.toml and its provenance.")`, and append to its description: " With spec or char, also returns why the optimizer picked the node (provenance)." Append to the `optimize` and `solve_tree` descriptions: " With out, also writes <out>.provenance.json recording why each passive was picked."
- UI: `TreeProgressionStep` gains `#[serde(skip_serializing_if = "Option::is_none")] pub why: Option<String>` (`None` in the literal at `src/ui/tree_progression_types.rs:129`). At the end of `build_tree_progression_sync`, read `read_pick_provenance(&char_dir.join("spec.toml"))`; when `Some`, compute `plan_why_map(&prov, &res.graph, base_spec)` once and set `step.why` for every step. An unreadable sidecar logs a warning and leaves `why` empty; it must not fail the overview. In `web/tree-hud.js:161-163`, inside the Progression section after the `Paired` line, add `${progStep.why ? `<div class="tt-muted"><strong>Why:</strong> ${escapeHtml(progStep.why)}</div>` : ''}`. Before editing `web/`, run the `modern-web-guidance` search for "accessible tooltip" as `.agents/skills/modern-web-guidance/SKILL.md` requires; keep the existing `role="tooltip"` element and classes (ADR-0006).

### What happens when the tree changes after the run

- Hand edit of `spec.toml`: the sidecar is untouched; readers report `tree_changed: true`, `added_after_run` for new nodes, `removed_after_run` for removed ones, and the attribute-changed suffix. Untouched nodes keep their recorded reason.
- UI What-If apply and live capture write `live.toml`, never `spec.toml`, so the plan's provenance stays valid. The tooltip shows `Why:` only on planned nodes (progression steps); live-only nodes already carry the `To Respec (Live)` or diff badges.
- `optimize --out` or `solve-tree --out` to the same path rewrites both files. To another path, the old sidecar stays with its old spec.
- An aborted run (engine unverified) writes neither file, as today.

### Edge cases

- Inputs that are XML or share codes can be optimized with `--out`; the sidecar goes next to the out path. `node --spec <xml>` is an error, because there is no spec file to compare.
- Benchmark jewel sockets are greedy picks with `target_kind: "jewel_socket"`; the socketed benchmark jewel is in `tree.jewels` as today.
- The anointed notable is not a tree node; it is recorded only in `run.anoint` (when `apply_top_anoint` applied it), and `node <anointed id> --char` reports it in `why`.
- `solve-tree --backbone-only` has no greedy result; nodes are `required`, `quest`, `ascendancy` or `backbone`, and `run.audit` is absent.
- A node that the pipeline adds by a path not covered here gets `unexplained`. The behavioral test fails if any node of its run is `unexplained`, so a new stage that adds nodes must extend the classifier in the same change.
- `build.rs` must not fail the build: any git error gives `unknown`. It prints `cargo:rerun-if-changed` for the paths returned by `git rev-parse --git-path HEAD` and `--git-path logs/HEAD` (worktree-safe), and for `src`, `Cargo.toml` and `Cargo.lock`. `lua/` is loaded at runtime, so `-dirty` does not cover Lua edits; `run.upstream` and `pob2_version` cover the vendored engine.

## Out of scope

- Embedding provenance in `what_if` rows (spec 01), `eval` or `audit` output.
- Recording reasons for removals (LNS destroys, barrier prunes); only the final tree is explained. Spec 04 adds `run.dropped` for the notables its own stage drops.
- Changing what the optimizer picks; spec 04 does that.
- The description in `meta.description`; spec 05 regenerates it from `run.audit`.
- Removing intermediate specs from `OptimizeReport` to offset the added bytes (see open questions).

## Build steps

1. `build.rs` (new): set `POE2LAB_GIT_REV` as described in Edge cases. No comments (ADR-0005).
2. `src/optimizer/greedy_report.rs` (new): move `GreedyStepRecord` and `GreedyFillResult` from `src/optimizer/greedy.rs:335-371`, add `terms`. Update imports in `src/optimizer/greedy.rs`, `stages.rs:21`, `types.rs:20`, `helpers.rs:25`, and the re-export list in `src/optimizer/mod.rs:43-47` to name `greedy_report` (ADR-0007: migrate the imports, no `pub use` left behind in `greedy.rs`).
3. `src/optimizer/objective.rs`: add `barrier_term_changes` and `attribute_shortfall_changes`. If `src/optimizer/what_if.rs` exists (spec 01 landed), replace its `terms` computation with `barrier_term_changes` in this change.
4. `src/optimizer/greedy.rs`: in `run_greedy_fill_loop`, capture `let before_metrics = state.base_metrics.clone();` just before the reload block at `:1181`, and set `terms` in the push at `:1225-1239` from `before_metrics` and `state.base_metrics`. Run `make tighten-ratchets`; the file must end below 1568 lines.
5. `src/optimizer/provenance.rs` and `src/optimizer/provenance_read.rs` (new, each under 450 lines): types, `provenance_run`, `RunAudit::from_final`, `build_pick_provenance`, the IO and view functions, `NodeReport`, `node_report`. Mount both in `src/optimizer/mod.rs` and re-export the public items.
6. `src/optimizer/types.rs`: add `provenance` to both reports.
7. `src/optimizer/helpers.rs`: replace `write_optional_buildspec` with `write_optional_outputs`.
8. `src/optimizer/pipeline.rs`: in the anoint block (`:112-128`) keep the applied recommendation as `Option<AnointPick>`; after the final audit (`:162`) build `provenance_run(RunTool::Optimize, ...)`, set `audit = Some(RunAudit::from_final(&audit_outcome))` and `anoint`, call `build_pick_provenance` with `res.graph`, `base_spec`, `&opts.extra_required`, the completed stage results and `&current_spec`; write with `write_optional_outputs` at `:164`; put it in the report. `src/optimizer/solve.rs`: the same with `RunTool::SolveTree`, no audit, before `:85`.
9. MCP: if `src/mcp/schema.rs` does not exist, first move `type Prop`, `tool_def` and the `p_*` helpers (`src/mcp/tools.rs:394-517`) into it with `pub(super)` visibility exactly as spec 01 step 1 describes, check that `tools/list` bytes do not change, and run `make tighten-ratchets`. Then extend `NodeToolArgs`, the `node` definition and dispatch, and the two descriptions.
10. CLI: extend `NodeArgs`, `run_node` and `print_node_pretty` in `src/cli/query.rs`.
11. UI: `src/ui/tree_progression_types.rs`, `src/ui/tree_progression.rs`, `web/tree-hud.js` as above.
12. Tests: add the behavioral test below; in `mcp_non_pob_tools_match_cli_json` (`tests/mcp_tests.rs:442`, next to `:461-464`) add one parity pair: MCP `node` with `{"id_or_name": 31950, "spec": <shadow fixture path>}` against `run_cli_json(&["node", "31950", "--spec", <shadow fixture path>], false)`; both report `status: "no_provenance"`.
13. `scripts/strip-comments.py check HEAD`, `make tighten-ratchets`, then the gates.

## Verification

### Behavioral test

Add `test_optimize_records_pick_provenance_and_flags_later_edits` to `tests/milestone5_tests.rs`, reusing `clean_act6_warrior_required_only_spec()` (`:34-43`) and the exact `OptimizeOptions` of `test_optimize_end_to_end_seeded_reproducible_full_audit_and_beats_backbone` (`:57-68`: seed 20261212, `max_bundle_cost` 6, `max_candidates_per_step` 36, `max_main_points` 46, anoint top 5 with Tier C verification), plus `out_spec_path: Some(dir.path().join("plan.toml"))` in a `tempdir()`.

1. Run `optimize_spec_with_supervisor` once. Read `plan.provenance.json` with `read_pick_provenance`; assert it is `Some` and equal to `report.provenance`.
2. Run header: `seed == 20261212`, `upstream == report.upstream`, `poe2lab_rev` non-empty, `audit.passed == report.passed`, `profile == "balanced"`, `milestone == "act6"`.
3. Every node in `report.spec.tree.nodes` and `weapon_set_1..3` has an entry, none is `unexplained`, and the set of keys equals the allocated set. 7721 and 32416 are `required` with `source == "spec"`.
4. For every greedy step whose target is allocated, the target's entry is `greedy` and its `step` equals the largest `step` among `report.greedy_fill.steps` whose `added_nodes` contain it. Every `travel` entry's `step` points at a step whose `added_nodes` contain the node and whose target is `target`.
5. `serde_json::to_vec(&provenance).len() < 8192`.
6. Staleness: load the written `plan.toml`, remove the allocated `greedy` node with the highest step from `tree.nodes` (no legality needed; the reader only compares sets), add 47175's neighbour that is not allocated (any id from `graph.neighbors(class start)` absent from the tree), and save it to `edited.toml` with `write_buildspec_file`; copy the sidecar to `edited.provenance.json`. With `node_provenance_view`, assert: the removed node is `removed_after_run` and its `why` starts with `Removed after the run`; the added node is `added_after_run`; an untouched `required` node is `recorded` with `why` `Required by the plan (tree.required)`; all three have `tree_changed == true`.

Measured with the CLI on the same input and options (the warrior baseline translated to JSON): 4.0 s, passed, FullDPS 2410.1, TotalEHP 9014.0, 16 greedy steps. LNS re-added jewel sockets 11753 (steps 9 and 14) and 19598 (steps 11 and 16), so step 4 of the test exercises the last-step rule. The prototype explained all 46 nodes (12 greedy, 27 travel, 5 backbone, 2 required) in 5,477 B compact.

Wrong implementations this catches: no sidecar or a sidecar that differs from the report; attributing a node to the first step that added it (11753 and 19598 would show steps 9 and 11); leaving travel or backbone nodes unexplained; a reader that ignores edits (removed node reported as recorded); a reader that drops all reasons once anything changed (the untouched required node would lose its reason).

### End-to-end check

```bash
mkdir -p /tmp/p03 && cp builds/deadeye-dogfood/spec.toml /tmp/p03/deadeye.toml
target/release/poe2lab optimize /tmp/p03/deadeye.toml --seed 7 --exploration-noise 0.1 --json --out /tmp/p03/s7.toml > /tmp/p03/s7.json
target/release/poe2lab node 37408 --spec /tmp/p03/s7.toml
target/release/poe2lab node 2254 --spec /tmp/p03/s7.toml --json | python3 -c 'import json,sys; print(json.load(sys.stdin)["provenance"]["why"])'
wc -c /tmp/p03/s7.provenance.json
```

Expected, if the deadeye plan is still the one at `c75038b` (spec 06 may have rewritten it; then check shapes only): `s7.provenance.json` exists with 92 entries and no `unexplained`, under 16 KB pretty. `node 37408` (run before spec 04 lands; afterwards Staunching is dropped from this run) prints a `why:` line naming greedy step 3 as a guardrail pick with `Str short -5` and `+0 DPS/pt`, and a `run:` line with seed 7. Optimize wall time stays within 2% of the same run without the change (about 14 s for seed 7; provenance adds only BFS work). Then open the UI on a scratch character whose `spec.toml` and `spec.provenance.json` are copies of `s7.toml` and its sidecar, hover Staunching, and take a screenshot of the tooltip showing `Why:`.

### Gates

`make check`, `make check-full`, `make promises`, and `make ui-smoke` with a screenshot of the tooltip with and without a `Why:` line, because `web/` changes.

## Done when

- [ ] `optimize --out` and `solve-tree --out` (CLI and MCP) write `<out>.provenance.json`, and both reports carry the same record as `provenance`.
- [ ] `GreedyStepRecord` lives in `src/optimizer/greedy_report.rs` with `terms`, `greedy.rs` shrank and its ratchet was tightened.
- [ ] `node --spec/--char` (CLI) and `node` with `spec`/`char` (MCP) return the provenance block, in JSON parity; plain `node` output is unchanged.
- [ ] The tree tooltip shows `Why:` for planned nodes when the sidecar exists.
- [ ] `test_optimize_records_pick_provenance_and_flags_later_edits` failed before the change and passes after it.
- [ ] `make check`, `make check-full`, `make promises` and `make ui-smoke` pass; no ratchet went up.
- [ ] This spec file is deleted in the commit that lands the test (ADR-0001).

## Open questions

- Should `OptimizeReport` drop the intermediate specs (`greedy_fill.spec`, `attributes.spec`, `weapon_set_split.spec`) now that provenance explains the stages? Recommended: yes, in a later headline spec for `optimize` (spec 02 lists it as next); they are full `BuildSpec` copies and would more than pay for the 9 to 15 KB added here.
- Should `what_if` explain rows carry a one-line `why` per branch? Recommended: not now. Spec 01's row budget is tight and `node --char` gives the reason for any row in one call; revisit after using both.
- Should `node` default to the active character when neither `spec` nor `char` is given? Recommended: no. `node` stays a pure catalogue lookup unless the caller names a build.
- Should the sidecar be compact JSON to save about 40%? Recommended: no. Pretty JSON matches how specs are written, and readers use `node` rather than reading the file.
