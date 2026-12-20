# 04 Re-test attribute-only picks after the attribute stage

- Status: proposed, not started. Line references are at `c75038b`; every file this spec touches is unchanged at `5c5ed08` except `src/optimizer/types.rs` (one import added at `:22`, so later lines move down 1, and 3 lines appended) and `src/optimizer/mod.rs` (`mod slot_priority` added, so the re-export list moved down 1 line).
- Depends on: 03 (`GreedyStepRecord.terms`, `ObjectiveMetrics::barrier_term_changes`, `src/optimizer/greedy_report.rs`, `PickProvenance` and its builder). This spec extends the types 03 defines; if 03 has not landed, build it first.
- Files touched: `src/optimizer/attr_prune.rs` (new), `src/optimizer/stages.rs`, `src/optimizer/objective.rs`, `src/optimizer/greedy_refine.rs`, `src/optimizer/types.rs`, `src/optimizer/mod.rs`, `src/optimizer/pipeline.rs`, `src/optimizer/solve.rs`, `src/optimizer/provenance.rs`, `src/optimizer/provenance_read.rs`, `src/cli/mod.rs` (one doc line), `tests/optimizer_core_tests.rs`.
- Parallel with: 01, 02, 07, 08, 09. Build after 03 and before 05; 05 edits `pipeline.rs` and `solve.rs` again.

## Goal

When the greedy fill took a notable only to close an attribute shortfall that the attribute stage later covers with generic attribute nodes, the optimizer drops that notable (and the travel that only led to it), re-solves attributes, spends the freed points on the best remaining picks, and keeps the result only if it is legal, still passes the guardrail barrier and scores better. The owner then no longer sees picks like Staunching or Arcane Alchemy that exist only for +10 Str or Int.

## Evidence

All runs use `target/release/poe2lab` built at `c75038b`, on copies under `/tmp` (never on `builds/`). Other agents ran optimize jobs at the same time, so wall times are inflated.

```bash
cp builds/deadeye-dogfood/spec.toml /tmp/p04/deadeye.toml
target/release/poe2lab optimize /tmp/p04/deadeye.toml --json > /tmp/p04/s0.json
for s in 1 2 3 7; do target/release/poe2lab optimize /tmp/p04/deadeye.toml --seed $s --exploration-noise 0.1 --json > /tmp/p04/s$s.json; done
```

A candidate below is an allocated greedy target whose last pick step (spec 03 rule) reduced an attribute shortfall, read from the step metrics.

| Run | Passed | FullDPS | TotalEHP | Candidates (step, DPS/pt, EHP/pt, shortfall closed) | Attribute-only? |
|---|---|---|---|---|---|
| Deadeye seed 0, no noise | yes | 8267.29 | 7458.18 | Flow Like Water 49220 (1, 36.4, 89.4, Dex 20 Int 25); Pure Energy 2254 (2, 0, 50.3, Str 15 Dex 5 Int 12) | No. Flow Like Water carries DPS. Pure Energy is not a leaf: removing it also cuts off 14666 and Dampening Shield 9642; removing those three and flipping attribute nodes 60685 and 60505 to Int keeps Int at 57 but costs 9.6% EHP (6745) and fails BELOW_PHYS_MAX_HIT_FLOOR. |
| Deadeye seed 7, noise 0.1 | yes | 7674.03 | 7252.01 | also Staunching 37408 (3, 0, 23.9, Str 5); Master Fletching 30341 (4, 51.2, 19.6, Dex 7) | Yes, Staunching. Removing it: FullDPS unchanged, TotalEHP −0.80%, Str 132 to 122 against 57 required, audit still passes. |
| Deadeye seed 2, noise 0.1 | yes | 7206.61 | 8381.67 | Staunching 37408 (4, 0, 23.9, Str 5) plus three DPS or EHP picks | Yes, Staunching. |
| Deadeye seeds 1 and 3, noise 0.1 | yes | 7290.7, 10593.1 | 7992.5, 8057.6 | DPS picks plus Pure Energy (s1) and Embracing Frost 9928 (s3, 0 DPS, 86.9 EHP/pt, Int 2) | None found (Embracing Frost not tested by removal). |
| Warrior required-only test spec, `milestone5_tests` options | yes | 2410.1 | 9014.0 | Brutal 5710 (1, 48.1, 98.1, Str 10) | No. Greedy also took Battle-hardened 56910 (Str 30) and Blade Catcher 17029 (Str 25, 0 DPS); both are gone from the final tree after LNS rounds. |
| Shadow endgame fixture, `--allow-unverified` (84 s) | no | 1260 | not recorded | Nimble Hands 49220 (the Shadow's name for that node), Pure Energy, Shadewalk 48198, Insightfulness 116 | No; Nimble Hands carries 57 DPS/pt, the others 104 to 337 EHP/pt. |

So after `c75038b` attribute-only picks still happen, but in this sample only under exploration noise (2 of 4 noisy deadeye seeds, always Staunching), not on the default seed. The owner's current plan still contains Arcane Alchemy 46224 and Staunching 37408 from the pre-fix runs (measured at `5ddba70`: dropping {49799, 46224}, flipping 12253 and 13411 from Str to Int and spending the 2 points on 24070 and 58397 gave FullDPS +1.17% and TotalEHP −0.83%).

Refill measurements. The pipeline has no such stage yet, so each was approximated with the CLI: optimize the finished plan with every other node passed as `--required`, the dropped notable as `--block`, and the same point cap, so greedy refills only the freed points and the attribute stage runs after it.

| Plan | Dropped | Refill | FullDPS | TotalEHP | Wall |
|---|---|---|---|---|---|
| Deadeye s7 (7674.03 / 7252.01) | {37408} | Bow Damage 8573 (1 pt) | 7909.11 (+3.07%) | 7193.94 (−0.80%) | 3.0 s |
| Deadeye s7 | {60738, 37408} | Essence of the Mountain 32683 (2 pts) | 7759.19 (+1.11%) | 7193.94 (−0.80%) | 2.8 s |
| Deadeye s2 (7206.61 / 8381.67) | {37408} | Saqawal's Talon 62237 | 7206.61 (0%) | 8800.97 (+5.00%) | 3.2 s |
| Warrior baseline + path 26532, 41657, 45992 to Blade Catcher 17029, 42 points; incumbent after the attribute stage 1113.39 / 9280.85 | {17029} | Smash 45363 | 1195.82 (+7.4%) | 9280.85 (0%) | 0.9 s |
| same | {26532, 41657, 45992, 17029} | Smash, Devastation 48006, Defender's Resolve 64327, Melee Damage 19011 | 1362.05 (+22.3%) | 9327.28 (+0.5%) | 1.0 s |
| same | {26532, 41657, 45992, 17029, 36629, 44659} | Smash, Devastation, Blood Rush 39083 | 1420.03 (+27.5%) | 8943.97 (−3.6%) | 1.1 s |

The warrior case was built for this spec and is the behavioral test fixture. Its commands: `optimize /tmp/p04/warrior_bc.json <--required for every non-free node except the dropped ones> --block 17029 --seed 0 --max-bundle-cost 6 --max-candidates 36 --max-main-points 42 --skip-weapon-set-split --skip-anoint --json`. Every run passed the full audit. Two facts follow from the table: no single branch choice wins (the smallest branch wins on deadeye s7, the largest on the warrior), and the refill gain ranges from 0 to +27% DPS.

Other measurements this design relies on:

- PoB2 does not zero DPS when an attribute requirement is unmet: removing the Blade Catcher branch from the warrior incumbent left FullDPS at 1113.39 with Str 93 (4-node branch) or 83 (6-node branch) against 108 required, and only TotalEHP fell (8806.04, 8715.52). So a removal delta shows an attribute-only pick as zero DPS loss plus an attribute shortfall.
- Lost attribute points also move other guardrails. `poe2lab audit` on the warrior incumbent with the branch removed and no attribute repair: 1 node removed gives only attribute errors (Pass 3 STARTER_GEAR_RESOURCES_FAILED, Pass 5 UNMET_ATTRIBUTE_REQUIREMENT, Str 93 of 108); 4 or 6 nodes removed also give BELOW_PHYS_MAX_HIT_FLOOR (2475 and 2453 against 2500). The refilled analogs of those same removals pass every guardrail. So a screen that rejects any max-hit shortfall would wrongly discard the best option.
- The attribute stage takes 99 to 274 ms and a refill greedy of 1 to 6 points takes 189 to 467 ms in the runs above. A full deadeye optimize took 14.1 to 33.5 s, of which greedy was 11.8 to 30.6 s.
- On the warrior incumbent, removing Brutal's 3-point branch costs 22.18% FullDPS.

## Current behavior

- Stages: `run_tree_pipeline_stages` (`src/optimizer/stages.rs:144-394`) runs `greedy_fill` (`:277-301`, `greedy_cfg` built at `:279-290`), then `solve_attributes` (`:303-322`, inside `if cfg.run_attributes` at `:307`), then the weapon-set split (`:324-361`), then `finalize_allocation_order` (`:364-371`). `TreeStagesCompleted` is at `:121-130`; `stage_env` and `res.starter_profiles` are in scope at the greedy call.
- Why greedy takes attribute notables: during greedy, generic attribute nodes keep the choice they had when added (class default from `normalize_generic_attributes`, `src/optimizer/greedy_support.rs:57-68`, or `assign_deficit_attributes`, `:72-104`, for nodes a bundle adds). Greedy has no move that flips an existing attribute node, so when the barrier includes an attribute shortfall (`src/optimizer/objective.rs:259-266`, shortfall/100 added to `resource_deficit` when `require_attributes_met`), a nearby +10 or +15 attribute notable is the cheapest barrier cut and wins at tier 4 or 5 (`classify_candidate_tier`, `src/optimizer/greedy_search.rs:34-64`). The attribute stage then flips nodes to cover every requirement, and nothing re-tests the notable.
- `prune_barrier_deadweight` (`src/optimizer/greedy_refine.rs:40-139`) cannot catch it. It runs once, inside the greedy loop (`src/optimizer/greedy.rs:1241-1252`), the first time the build turns feasible after at least 10 barrier points; it only removes a branch whose removal keeps the build feasible at that moment, before any flips, so removing the attribute notable reopens the shortfall and is refused; it allows at most 0.5% DPS loss (`greedy_refine.rs:76`) and ignores EHP.
- `refine_tree_lns` (`src/optimizer/greedy_refine.rs:141-318`) runs only when greedy filled at least 16 points (`src/optimizer/greedy.rs:787-790`) and also before the attribute stage, with the same unflipped attributes. It drops an attribute notable only when a destroy and refill round happens to find something better (it did for Blade Catcher in the warrior run).
- Reusable pieces: `enumerate_removable_set0_branches` (`src/optimizer/greedy_support.rs:289-376`, protects weapon-set grants, alternate starts, point grants, radius enablers, multiple choice nodes and the caller's set; returns branches sorted by size), `apply_branch_removal` (`:378-400`, drops the nodes and any non-user jewel in a removed socket, then normalizes attributes), `eval_branch_removals` (`:402-447`, one Tier A delta batch, about 2 ms per branch, returning full `ObjectiveMetrics` including attribute shortfalls). `load_and_eval_boss_view` (`src/optimizer/greedy.rs:1433-1446`) loads the boss-scoring spec and returns `(ObjectiveMetrics, BaseRawScalarSnapshot, include_minion)`. `is_better_objective` (`src/optimizer/greedy_search.rs:11-31`) ranks feasible over infeasible, then lower barrier, then FullDPS (tolerance 0.01%), then TotalEHP. `greedy_fill` (`src/optimizer/greedy.rs:695-851`) is public, takes any legal spec and fills up to `max_main_points`; it runs LNS only for 16 or more free points and the barrier prune only when it starts infeasible. `solve_attributes` (`src/optimizer/attrs.rs:42-300`) returns `AttributeSolverResult` (`src/optimizer/attrs_types.rs:101-115`) with `spec`, `final_metrics`, `final_deficits`, `final_counts` and `tree_validation`.
- `GreedyFillResult.benchmark_jewel_used` holds the jewel base greedy locked; `GreedyFillConfig.benchmark_jewel` accepts a base or key (`benchmark_jewel_for_base`, `src/guardrails/profiles.rs:318`), so a refill can reuse it without probing.
- `build_leveling_allocation_order` (`src/optimizer/allocation_order.rs:17-110`) ignores hint ids that are not allocated and orders unhinted nodes itself, so refill nodes need no change to `finalize_allocation_order`.

## Design

### Decisions

- One new stage, "Stage 4b attribute-only prune", runs right after the first `solve_attributes` in `run_tree_pipeline_stages`, before the weapon-set split, whenever greedy and the attribute stage both ran. It runs for `optimize` and `solve-tree` alike. No config flag: it costs nothing when no candidate exists, it only accepts strict improvements, and `--block` already lets a user keep a notable out.
- Candidates come from the greedy trace, not from node stat text: an allocated notable or keystone target whose last pick step (spec 03 rule) has a negative `str`, `dex` or `int` entry in `GreedyStepRecord.terms`. That is exactly "picked to close an attribute shortfall". Whether it was picked only for that is decided by PoB2 in two steps. A cheap screen on the removal delta rejects it when it loses more than 0.5% FullDPS or opens a resist or clear-DPS shortfall, which no attribute flip can restore. Max-hit, recovery and resource shortfalls can come from the lost attribute points themselves (the warrior evidence above), so the screen lets them through and the trial, which repairs attributes and refills, judges feasibility.
- A candidate's removal options are the enumerated removable branches that contain it and no other notable, keystone, jewel socket or protected node. The stage tries the smallest and the largest option that pass the screen (one trial if they are the same) and keeps the better result, because the measurements show either can win.
- Feasibility is never traded: the stage does nothing unless the attribute-stage result is feasible, and accepts a trial only when the re-solved spec is legal, spends every freed point, is feasible, and `is_better_objective` ranks it above the incumbent. This is the same objective greedy and the attribute stage use, so the stage cannot make the final result worse by the optimizer's own measure.
- Attribute repair reuses `solve_attributes` (the source of truth for flips) instead of a new flip heuristic. It runs before the refill only when the removal left the build infeasible, so in the usual case greedy refills from a feasible base and scores by DPS instead of chasing attributes again; if the base is still infeasible after the repair, greedy refills barrier-first as it always does, and the acceptance rule decides. It runs once more after the refill to place any generic nodes the refill added.
- Bound: at most `MAX_ATTR_PRUNE_TRIALS = 4` trials per run, each candidate at most once, candidates in ascending pick-time DPS per point. Expected cost: one Tier C load plus a delta batch (about 0.1 s) per screened candidate, and 0.5 to 0.9 s per trial; about 1 to 1.5 s on a run like deadeye s7, at most about 3.5 s, and 0 s when no candidate exists.
- Provenance (spec 03) records each drop in `run.dropped`, marks refill nodes with `source: "attr_prune"` and `replaces`, and `node <id> --char` reports a dropped notable as `dropped` with the reason.

### Algorithm

```text
prune_attribute_only_picks(stage, incumbent, candidates, starter_profiles, sup, config):
  report.initial_metrics = incumbent.final_metrics
  if candidates is empty: return outcome with no PoB2 call
  if !incumbent.final_metrics.feasible: report.skipped = "not feasible after the attribute stage"; return
  best = incumbent.clone(); trials = 0
  for cand in candidates (given order):
    if trials == MAX_ATTR_PRUNE_TRIALS: report.skipped_candidates += remaining ids; break
    if cand.node_id not in best.spec.tree.nodes: continue
    (grants, _) = validate_tree_inferred(graph, &best.spec, milestone_ctx, strict_ws_pool)
    protected = best.spec.tree.required ∪ config.user_jewel_sockets
    options = enumerate_removable_set0_branches(graph, &best.spec, &grants, &protected, 14)
              keep b where b.node_ids contains cand and every other id is not notable, keystone or jewel socket
    if options is empty: screened(cand, NoBranch); continue
    (base, _, include_minion) = load_and_eval_boss_view(sup, &best.spec, &boss_ctx, &mut tier_c)
    (removed_metrics, n) = eval_branch_removals(sup, &best.spec, &boss_ctx, include_minion, &base, &options)
    passing = options whose screen_removal(base, m) is Passed, in size order
    if passing is empty: screened(cand, screen of the smallest option); continue
    screened(cand, Passed)
    tries = [passing.first, passing.last] deduplicated
    cand_best = None
    for opt in tries while trials < MAX_ATTR_PRUNE_TRIALS:
      trials += 1
      trial = run_trial(best, cand, opt, removed_metrics[opt])
      bar = cand_best.metrics or best.final_metrics
      if trial.verdict is pending and is_better_objective(trial.result.final_metrics, bar): cand_best = trial
    if cand_best: mark it Accepted, others NotBetter; best = cand_best.result; report.dropped.push(cand)
  report.final_metrics = best.final_metrics
  outcome.attributes = Some(best) if report.dropped is not empty

run_trial(best, cand, opt, m):
  spec = best.spec.clone(); apply_branch_removal(graph, &mut spec, &opt.node_ids, &config.user_jewel_sockets, &mut Vec::new())
  if !validate_tree_inferred(...).legal: verdict Illegal
  if !m.feasible:
    pre = solve_attributes(graph, &spec, ...); spec = pre.spec
  refill_cfg = config.greedy with blocked_nodes ∪ {cand}
  fill = greedy_fill(stage, &spec, starter_profiles, sup, &refill_cfg)
  if fill.final_points_used < best.tree_validation.budget.main_set0_used: verdict PointsLeft
  post = solve_attributes(graph, &fill.spec, ...)
  if !post.final_metrics.feasible: verdict Infeasible
  else: pending, result = post
```

`screen_removal(base, m)`:

- `DpsLoss { pct }` when `finite_delta(base.boss_full_dps, m.boss_full_dps) > base.boss_full_dps * PRUNE_DPS_LOSS_TOL + 1e-6`, with `pct` the signed change in percent rounded to 2 decimals.
- `Guardrail { terms }` when `m.resist_deficit` or `m.clear_dps_deficit` exceeds `SCORE_EPS`. `terms` is `base.barrier_term_changes(&m)` (spec 03). The base is feasible, so either term means the notable carried resist or clear damage.
- `Passed` otherwise, including removals that open attribute, max-hit, recovery or resource shortfalls.

Blocking only the candidate (not its travel nodes) lets a refill reuse a kept path, which is how the deadeye s7 1-point trial reached Bow Damage through 60738.

### Types

`src/optimizer/attr_prune.rs` (new, L3, under 450 lines):

```rust
pub const MAX_ATTR_PRUNE_TRIALS: usize = 4;
const ATTR_PRUNE_MAX_BRANCH: usize = 14;

#[derive(Debug, Clone)]
pub struct AttrPruneConfig {
    pub greedy: GreedyFillConfig,
    pub attributes: AttributeSolverConfig,
    pub user_jewel_sockets: BTreeSet<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttrPruneCandidate {
    pub node_id: u32,
    pub name: String,
    pub step: usize,
    pub dps_gain_per_point: f64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub terms: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AttrPruneScreen {
    Passed,
    NoBranch,
    DpsLoss { pct: f64 },
    Guardrail { terms: BTreeMap<String, f64> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttrPruneVerdict { Accepted, NotBetter, Infeasible, Illegal, PointsLeft }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttrPruneScreened {
    pub node_id: u32,
    pub options: usize,
    pub screen: AttrPruneScreen,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttrPruneTrial {
    pub node_id: u32,
    pub removed_nodes: Vec<u32>,
    pub freed_points: u32,
    pub resolved_attributes_before_refill: bool,
    pub refill_steps: Vec<GreedyStepRecord>,
    pub refill_attributes: AttributeOverrides,
    pub full_dps: f64,
    pub total_ehp: f64,
    pub full_dps_pct: f64,
    pub total_ehp_pct: f64,
    pub verdict: AttrPruneVerdict,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttrPruneReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
    pub candidates: Vec<AttrPruneCandidate>,
    pub screened: Vec<AttrPruneScreened>,
    pub trials: Vec<AttrPruneTrial>,
    pub dropped: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_candidates: Vec<u32>,
    pub initial_metrics: ObjectiveMetrics,
    pub final_metrics: ObjectiveMetrics,
    pub tier_a_evaluations: usize,
    pub tier_c_verifications: usize,
}

pub struct AttrPruneOutcome {
    pub report: AttrPruneReport,
    pub attributes: Option<AttributeSolverResult>,
}

pub fn attribute_pick_candidates(
    graph: &PassiveGraph,
    steps: &[GreedyStepRecord],
    spec: &BuildSpec,
) -> Vec<AttrPruneCandidate>;

pub fn prune_attribute_only_picks(
    stage: &StageEvalEnv<'_>,
    incumbent: &AttributeSolverResult,
    candidates: &[AttrPruneCandidate],
    starter_profiles: &StarterGearProfileFile,
    sup: &mut PobSupervisor,
    config: &AttrPruneConfig,
) -> Result<AttrPruneOutcome>;
```

- `attribute_pick_candidates`: for each target id, take the step with the largest `step` whose `added_nodes` contain it (the spec 03 rule); keep targets with `target_kind` notable or keystone, allocated in `spec.tree.nodes` and not in `spec.tree.required`, whose step `terms` has a negative `str`, `dex` or `int`. `name` from `graph.node(id)`, `dps_gain_per_point` from the step. Sort ascending by `dps_gain_per_point`, then by `step`.
- `full_dps_pct` and `total_ehp_pct` compare the trial's `final_metrics` with the metrics of the incumbent the trial started from, rounded to 2 decimals. `refill_attributes` is the refill spec's `tree.attributes` restricted to generic nodes the refill added; `refill_steps` keep the refill's own 1-based step numbers.
- The boss view context is built the way `evaluate_spec_tier_c_objective` builds it (`src/optimizer/finalize.rs:338-345`), with `floors` from `stage.profile.survivability_for_milestone(&stage.milestone.name)` and the `has_claimed_*` flags from `spec_has_claimed_mana_sustain` and `spec_has_claimed_life_sustain` on the incumbent spec.
- `src/optimizer/objective.rs`: add `pub(crate) const PRUNE_DPS_LOSS_TOL: f64 = 0.005;` next to `SCORE_EPS` (`:16`) and use it in `prune_barrier_deadweight` (`src/optimizer/greedy_refine.rs:76`) by extending its existing `use super::objective::ObjectiveMetrics;` import, so both prunes share one tolerance without growing `greedy_refine.rs` (449 of 450 lines).

### Pipeline wiring

- `src/optimizer/stages.rs`: after `timings.attributes_ms = ...` (`:321`), still inside `if cfg.run_attributes`, when `greedy_res` and `attr_res` are both `Some`: build candidates with `attribute_pick_candidates(res.graph, &fill.steps, &attrs.spec)`; build `AttrPruneConfig { greedy: GreedyFillConfig { benchmark_jewel: Some(fill.benchmark_jewel_used.clone()), ..greedy_cfg.clone() }, attributes: attr_cfg.clone(), user_jewel_sockets: backbone_spec.tree.jewels.keys().copied().collect() }`; call `prune_attribute_only_picks(&stage_env, attrs, &candidates, res.starter_profiles, sup, &cfg).context("Stage 4b attribute-only prune failed")?`; when `outcome.attributes` is `Some`, replace `current_spec` and `attr_res` with it; store `outcome.report` in a new `attr_prune: Option<AttrPruneReport>` local and time it into `timings.attr_prune_ms`.
- `TreeStagesCompleted` gains `pub(super) attr_prune: Option<AttrPruneReport>`.
- `src/optimizer/types.rs`: `PipelineTimingsMs` gains `pub attr_prune_ms: u64` after `attributes_ms`; `OptimizeReport` and `SolveTreeReport` gain `#[serde(default, skip_serializing_if = "Option::is_none")] pub attr_prune: Option<AttrPruneReport>` after `attributes`. `src/optimizer/pipeline.rs` (`:167-195`) and `src/optimizer/solve.rs` (`:90-111`) copy `completed.attr_prune` into it.
- `src/optimizer/mod.rs`: `mod attr_prune;` and re-export `AttrPruneCandidate, AttrPruneConfig, AttrPruneOutcome, AttrPruneReport, AttrPruneScreen, AttrPruneScreened, AttrPruneTrial, AttrPruneVerdict, MAX_ATTR_PRUNE_TRIALS, attribute_pick_candidates, prune_attribute_only_picks` (the test needs the function and config; the report types are part of `OptimizeReport`).
- `src/cli/mod.rs:119`: change the optimize doc line to `Greedy -> Attributes -> Attribute-only prune -> WS split`, keeping it one line.

### Provenance (extends spec 03)

- `ProvenanceInputs` gains `pub attr_prune: Option<&'a AttrPruneReport>`.
- `NodeReason` gains `#[serde(default, skip_serializing_if = "Option::is_none")] pub replaces: Option<u32>`. Accepted trials' `refill_steps` are appended after the greedy steps for the "last step that added the node" rule; nodes they explain get kind `greedy` or `travel` with `source: Some("attr_prune")` and `replaces: Some(dropped id)`. For generic nodes added by a refill, `attribute_by` compares the final choice with `refill_attributes` (`greedy` if equal, `attributes` if not) instead of the greedy-stage spec.
- `ProvenanceRun` gains `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub dropped: Vec<DroppedPick>`:

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DroppedPick {
    pub node_id: u32,
    pub name: String,
    pub step: usize,
    pub terms: BTreeMap<String, f64>,
    pub removed_nodes: Vec<u32>,
    pub freed_points: u32,
    pub refill_targets: Vec<u32>,
    pub full_dps_pct: f64,
    pub total_ehp_pct: f64,
}
```

- `ProvenanceStatus` gains `Dropped`, used by `node_provenance_view` when the node is not allocated and `run.dropped` lists it (checked before `NotAllocated` and `RemovedAfterRun`).
- New `why` texts, produced only in `src/optimizer/provenance_read.rs`:
  - refill target: `Refill step <n> after dropping <dropped name>: +<dps> DPS/pt, <ehp> EHP/pt; <cost> pts`
  - refill travel: `Path to <target name> (refill after dropping <dropped name>)`
  - dropped: `Dropped after the attribute stage: greedy step <s> took it to close <shortfalls>; attribute nodes cover that now. Its <freed> points went to <refill target names>: FullDPS <+x.x%>, TotalEHP <+y.y%>`

Example for deadeye s7: `Dropped after the attribute stage: greedy step 3 took it to close Str short -5; attribute nodes cover that now. Its 1 points went to Bow Damage: FullDPS +3.1%, TotalEHP -0.8%` (write `1 point` for 1).

### Edge cases

- Greedy skipped (`backbone_only`) or attributes skipped (`skip_attributes`): the stage does not run and `attr_prune` is absent.
- Infeasible incumbent: `skipped` is set and nothing changes; the final audit then fails exactly as today.
- A candidate that is also a weapon-set node: `enumerate_removable_set0_branches` only returns Set-0 branches, so it gets `NoBranch`.
- A candidate whose only branches contain another notable (Pure Energy in deadeye seed 0 shares its branch with Dampening Shield 9642): `NoBranch`; the stage never removes a second notable.
- A refill may re-add a travel node the trial removed (the deadeye 2-point option could re-add 60738); that is fine, the refill step explains it.
- The weapon-set split, anoint stage and final audit run after the prune as before. The final audit includes the starter-gear pass, which the barrier does not model; the prune could in principle remove a notable the starter gear needed for attributes. The joint reconcile in `src/optimizer/finalize.rs:87-146` re-solves attributes for that case. Unverified beyond the runs above, all of which kept passing; the end-to-end check compares audit results to catch it.
- Exploration noise: `greedy_cfg.seed` and `exploration_noise` carry into the refill, so a seeded run stays reproducible.

## Out of scope

- Making greedy itself aware of attribute flips (see Open questions).
- Re-testing notables picked for other barrier terms that later became redundant (for example resist picks after gear changes).
- Changing `prune_barrier_deadweight` or `refine_tree_lns` beyond sharing the DPS tolerance constant.
- Re-running the prune after the weapon-set split.

## Build steps

1. `src/optimizer/objective.rs`: add `PRUNE_DPS_LOSS_TOL`; use it at `src/optimizer/greedy_refine.rs:76`.
2. `src/optimizer/attr_prune.rs`: types, `attribute_pick_candidates`, `screen_removal`, `prune_attribute_only_picks`, `run_trial`. No comments (ADR-0005); doc comments on the two public functions only.
3. `src/optimizer/mod.rs`: mount and re-export.
4. `src/optimizer/stages.rs`: wire Stage 4b and `TreeStagesCompleted.attr_prune`.
5. `src/optimizer/types.rs`, `pipeline.rs`, `solve.rs`: `attr_prune_ms` and `attr_prune` in both reports.
6. `src/optimizer/provenance.rs`, `provenance_read.rs`: `DroppedPick`, `replaces`, `Dropped`, refill classification and the new `why` texts. Extend the spec 03 classifier test expectations only if they assert the full enum list.
7. `src/cli/mod.rs:119`: doc line.
8. Add the behavioral test, watch it fail to compile then fail on a stub that returns `attributes: None`, then pass.
9. `scripts/strip-comments.py check HEAD`, `make tighten-ratchets`, gates.

## Verification

### Behavioral test

Add `test_attribute_only_prune_drops_redundant_notable_and_refills` to `tests/optimizer_core_tests.rs`, next to the other `solve_attributes` and `greedy_fill` stage tests.

1. `let mut spec = common::clean_act6_warrior_baseline(); spec.tree.nodes.extend([26532, 41657, 45992, 17029]);` (the path to Blade Catcher; none of the three travel nodes is a generic attribute node). The spec is legal at 42 main points and passes the audit.
2. With `common::lock_supervisor()`, `shared_graph()`, `shared_keys()`, `shared_starter_profiles()`, the `act6` milestone and `balanced` profile, run `solve_attributes` with `AttributeSolverConfig::default()` to get `incumbent`; assert `incumbent.final_metrics.feasible`. Measured through the CLI analog: FullDPS 1113.39, Str 108 of 108, 8 Str and 6 Dex attribute nodes.
3. Call `prune_attribute_only_picks` with `StageEvalEnv { graph, milestone: act6, profile: balanced, keys }`, candidates Blade Catcher 17029 then Brutal 5710 (`step: 0`, `dps_gain_per_point: 0.0`, empty `terms`), and `AttrPruneConfig { greedy: GreedyFillConfig { seed: 0, max_bundle_cost: 6, max_candidates_per_step: Some(36), max_main_points: Some(42), ..Default::default() }, attributes: AttributeSolverConfig::default(), user_jewel_sockets: BTreeSet::new() }`.
4. Assert: `out.attributes` is `Some`; its spec does not contain 17029 and still contains 5710; `out.report.dropped == vec![17029]`; the `screened` entry for 5710 is `AttrPruneScreen::DpsLoss { pct }` with `pct < -5.0`; exactly two `trials` have `node_id == 17029` and one of them is `Accepted`; the pruned `final_metrics.feasible`; `tree_validation.budget.main_set0_used == 42`; `validate_tree_inferred` reports the pruned spec legal; pruned FullDPS `> 1.15 ×` the incumbent's.

Expected from the CLI analogs: the 1-node option refills to about 1195.8 (+7.4%) and the largest passing option, {17029, 26532, 41657, 45992, 36629, 44659} (the 10-node branch through 54232 lost 3.75% DPS on the pre-attribute plan, so it should fail the screen), to about 1420.0 (+27.5%), so the 6-node trial is accepted. The 1.15 bound sits between the smallest-option analog and the 4- to 6-node analogs (+22.3% to +27.5%). These are analogs through the full optimize command, not runs of the new function; record the real numbers in the commit message.

Wrong implementations this catches: dropping without refilling (FullDPS does not rise and 6 points stay unspent); judging feasibility right after the removal, before repairing attributes (every option opens a 15 to 25 Str shortfall, so nothing is accepted and `attributes` is `None`); a screen that also rejects max-hit shortfalls (the 4- and 6-node removals fail phys max hit before repair, so only the 1-node option is tried and +7.4% fails the bound); skipping the screen (Brutal gets a trial and its screen is not `DpsLoss`); trying only the smallest option (one trial for 17029, and +7.4% fails the bound); accepting the first feasible trial without `is_better_objective` (the 1-node trial is accepted, which fails the two-trial and bound assertions).

### End-to-end check

```bash
mkdir -p /tmp/p04 && cp builds/deadeye-dogfood/spec.toml /tmp/p04/deadeye.toml
target/release/poe2lab optimize /tmp/p04/deadeye.toml --seed 7 --exploration-noise 0.1 --json --out /tmp/p04/s7.toml > /tmp/p04/s7.json
python3 -c 'import json; d=json.load(open("/tmp/p04/s7.json")); p=d["attr_prune"]; print(p["dropped"], [(t["node_id"], t["removed_nodes"], t["verdict"], t["full_dps"]) for t in p["trials"]], d["objective"]["final_metrics"]["boss_full_dps"], d["objective"]["final_metrics"]["total_ehp"], d["passed"], d["timings_ms"]["attr_prune_ms"])'
target/release/poe2lab node 37408 --spec /tmp/p04/s7.toml
target/release/poe2lab optimize /tmp/p04/deadeye.toml --json > /tmp/p04/s0.json
```

Expected, if the deadeye plan is still the one at `c75038b` (spec 06 may have rewritten it; then check shapes only):

- Seed 7: `dropped == [37408]`; two trials for 37408, {37408} accepted (refill Bow Damage 8573, about FullDPS 7909) and {60738, 37408} `not_better` (refill Essence of the Mountain, about 7759); final FullDPS about 7909 against 7674.03 without the stage, TotalEHP about 7194 against 7252.01; `passed: true`; `attr_prune_ms` between 0.5 and 2 s. The other three candidates (Flow Like Water, Pure Energy, Master Fletching) appear in `screened` with `dps_loss`, `no_branch` or `guardrail` and no trial.
- `node 37408 --spec /tmp/p04/s7.toml` prints status `dropped` with the dropped `why` text; `node 8573` names refill step 1 after dropping Staunching.
- Seed 0: `dropped == []`, no trials, FullDPS 8267.29 and TotalEHP 7458.18 unchanged, `attr_prune_ms` under 300.
- `milestone5_tests` still pass: the warrior run's only candidate, Brutal, fails the screen, so its result is unchanged.

### Gates

`make check`, `make check-full`, `make promises`. No `web/` change.

## Done when

- [ ] Stage 4b runs after the attribute stage in `optimize` and `solve-tree`, and `attr_prune` plus `timings_ms.attr_prune_ms` appear in both reports.
- [ ] Deadeye seed 7 drops Staunching and gains FullDPS; seed 0 is unchanged.
- [ ] Provenance shows refill nodes with `replaces` and `node <dropped> --spec` reports `dropped`.
- [ ] `test_attribute_only_prune_drops_redundant_notable_and_refills` failed before the change and passes after it.
- [ ] `make check`, `make check-full` and `make promises` pass; no ratchet went up; `greedy_refine.rs` is still at most 450 lines.
- [ ] This spec file is deleted in the commit that lands the test (ADR-0001).

## Open questions

- Is the stage worth building, given that on the default seed it changes nothing and under noise it gained +3.1% DPS (s7) or +5.0% EHP (s2)? Recommended: yes. It is cheap when idle, spec 06 repairs the deadeye plan with multi-seed noisy runs where these picks do appear, and the owner's complaint is about exactly these picks.
- Should greedy instead stop taking these notables by discounting attribute shortfalls that existing attribute nodes could cover by flipping? Recommended: not now. Flips also move life, mana, ES and accuracy, so a discount would misprice the barrier and change the objective that the attribute stage, ascendancy scoring and the final audit share; `greedy.rs` is also at its 1568-line ratchet. Revisit if the prune triggers on most runs.
- Should acceptance also require that TotalEHP does not drop by more than some percentage? Recommended: no. The stage uses the optimizer's one objective (barrier, then DPS, then EHP), the guardrail floors already protect survivability (ADR-0004), and the measured accepted trials lost at most 3.6% EHP for +27.5% DPS. Revisit if a run shows a large EHP loss.
