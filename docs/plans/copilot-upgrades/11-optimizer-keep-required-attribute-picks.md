# 11 Keep the attribute picks of required nodes

- Status: proposed, not started. Line references are at `60d5498`. Specs 03, 04 and 05 are being built now and move lines in `src/optimizer/stages.rs`, `src/optimizer/pipeline.rs` and `src/optimizer/types.rs`; re-check every reference before editing. Measurements used `target/release/poe2lab` built 06:15 ET on 2026-12-20 (after `c75038b`).
- Depends on: 03 (provenance `attribute_by`), 04 (Stage 4b builds `AttrPruneConfig.attributes` from the same `attr_cfg` this spec changes) and 05 (edits `pipeline.rs` next to the lines this spec deletes), all landed. Must land before 06: with this spec in, 06's swap repair is no longer needed and 06's gate 4 holds by construction.
- Files touched: `src/optimizer/attrs_types.rs`, `src/optimizer/attrs.rs`, `src/optimizer/stages.rs`, `src/optimizer/pipeline.rs`, `src/optimizer/mod.rs`, `tests/milestone5_tests.rs`, `docs/architecture/ratchets.yaml` (tighten `src/optimizer/attrs.rs` only).
- Parallel with: 01, 02, 07, 08, 09. Not with 12: both edit `pipeline.rs`, and 12's expected numbers assume this spec. Build this one first.

## Goal

`optimize` and `solve-tree` never change the Str/Dex/Int choice of a generic attribute node that the input spec allocates, lists in `tree.required` (or `--required`) and gives an explicit choice in `[tree.attributes]`; the attribute stages choose only for the other nodes. If keeping those choices leaves a requirement unmet, the run fails the audit and says which kept nodes are involved, instead of quietly asking the player for a respec.

## Evidence

Measured on copies under `/tmp/spec11/` (never on `builds/`), 3 optimize runs in parallel while the foreman built other specs, so wall times are inflated.

```bash
B=target/release/poe2lab
mkdir -p /tmp/spec11 && cp builds/deadeye-dogfood/spec.toml /tmp/spec11/plan.toml
$B optimize /tmp/spec11/plan.toml --json --out /tmp/spec11/s0.toml > /tmp/spec11/s0.json
$B optimize /tmp/spec11/plan.toml --seed 3 --exploration-noise 0.1 --json --out /tmp/spec11/s3.toml > /tmp/spec11/s3.json
$B optimize /tmp/spec11/plan.toml --seed 5 --exploration-noise 0.1 --json --out /tmp/spec11/s5.toml > /tmp/spec11/s5.json
$B audit /tmp/spec11/s3.toml --milestone act1 --json
```

The stage that changed each node was read from the choice in `greedy_fill.spec`, `attributes.spec` and `spec` of each report. The input plan has 1140 and 15507 on Str and 48401 and 10909 on Int, all four in `tree.required`.

| Run (wall) | FullDPS / TotalEHP | 1140 | 15507 | 48401 | 10909 | Changed by | act1 audit, attribute errors |
|---|---|---|---|---|---|---|---|
| input plan | 10701.2 / 7043.6 | Str | Str | Int | Int | | none |
| seed 0, noise 0 (36.2 s) | 8267.3 / 7458.2 | Dex | Str | Int | Int | final starter reconcile | Str 12 below 17 (Attrition) |
| seed 3, noise 0.1 (26.0 s) | 10593.1 / 8057.6 | Str | Str | Int | Str | Stage 4 | Int 12 below 17 (Marabout Garb) |
| seed 5, noise 0.1 (26.8 s) | 9678.6 / 8531.8 | Dex | Str | Int | Dex | 1140: reconcile; 10909: Stage 4 to Str, then reconcile to Dex | Str 12 and Int 12 below 17 |

- Greedy never changed them: all three `greedy_fill.spec` keep the input choices. The weapon-set split did not apply in any run.
- `starter_attribute_reconciled` is true for seeds 0 and 5 and false for seed 3, matching the table.
- The flips break the act-1 stage the player is in right now. The derived act-1 tree is exactly the 19 required nodes, so a flipped live node removes 5 of a 17-point requirement. The input plan's act-1 audit has no attribute error (it fails only Pass 5 `NEGATIVE_SPIRIT` and `INSUFFICIENT_MANA_SUSTAIN`, like every plan; see spec 12).
- Keeping the choice costs nothing on this plan. Seed 3 with 10909 put back on Int and 61312 moved from Int to Str (spec 06's swap rule): act-6 audit FullDPS 10593.05 and TotalEHP 8057.59, identical to the run; the act-1 audit loses its attribute errors and keeps only `NEGATIVE_SPIRIT` and `INSUFFICIENT_MANA_SUSTAIN`.
- Fast analog for the test: `common::clean_act6_warrior_baseline()` written to TOML, with `tree.required = [1207, 7721, 13397, 32416]` and 1207 and 13397 moved from Str to Int, optimized with the options of `test_optimize_end_to_end_seeded_reproducible_full_audit_and_beats_backbone` (`--seed 20261212 --max-bundle-cost 6 --max-candidates 36 --max-main-points 46`): 4.6 s, `passed: true`, FullDPS 2422.9, TotalEHP 8823.1. Stage 4 made 5 changes: 1207 and 13397 from Int to Dex, and 6015, 8406 and 16168 from Str to Dex. Its initial attribute deficit was 0, so the two required nodes moved for objective gain (the surplus phase), not to meet a requirement.
- I could not build a case where kept choices make the requirements impossible. With all 38 paid baseline nodes required and all 14 of its attribute nodes on Int, the initial deficit was still 0 (Str 116 against 108) and Stage 4 changed all 14 (2.6 s, passed, FullDPS 1247.8). The failure branch below is designed, not measured.

## Current behavior

Every place that writes an attribute choice during `optimize` or `solve-tree`:

- `normalize_tree_attributes` (`src/tree/steiner.rs:806-849`), called by `SteinerBackbone::apply_tree_onto` (`src/tree/steiner.rs:152-166`) and `normalize_generic_attributes` (`src/optimizer/greedy_support.rs:57-69`). It keeps the explicit choice of every allocated node, gives the class default bucket (`default_attr_bucket`, `:851-858`) to allocated generic nodes without one, drops choices of unallocated nodes, and resolves a node listed twice by the order str, dex, int (`:818-830`). It never changes an explicit single choice. No change needed.
- Greedy: `bundle_add_nodes_and_attrs` (`src/optimizer/greedy.rs:373-392`) and the commit at `:1144-1147`, and the keystone anchors (`src/optimizer/greedy_anchors.rs:213-224`, `:321-329`), set choices only for `bundle.generic_attribute_nodes`, which are unallocated path nodes (`src/optimizer/greedy_frontier.rs:73-80`, `src/optimizer/greedy_search.rs:113-117`). The barrier prune and LNS protect `tree.required` (`src/optimizer/greedy_refine.rs:52`, `:152`). No change needed.
- Weapon-set split: `add_bundle_to_ws` (`src/tree/weapon_set/budget.rs:107-159`) sets choices only for bundle nodes that have none, and `protect_required_in_set0` (`src/tree/weapon_set/types.rs:58-59`, default true at `:78`) keeps required nodes in Set 0. No change needed.
- Milestone staging (`src/guardrails/milestone_prefix.rs:209-219`) only drops choices of nodes outside the prefix. No change needed.
- Stage 4 `solve_attributes` (`src/optimizer/attrs.rs:42-300`), called at `src/optimizer/stages.rs:307-322` and again after the weapon-set split at `:343-358`, both with `attr_cfg` from `:303-306`. It collects every allocated generic node (`collect_allocated_generic_nodes`, `src/optimizer/attrs.rs:678-701`, called at `:68`), builds `assignments` from the spec (`build_assignment_map`, `:703-725`, called at `:69`), and lets the deficit loop (`run_deficit_reduction_loop`, `:512-645`) and the surplus loop (`:129-232`) move any of them. Both loops and the fast-forward helpers (`symmetric_avail`, `src/optimizer/attrs_delta.rs:274-285`; `fast_forward_phase1_symmetric` and `fast_forward_phase2_symmetric`, `:323-437`) pick nodes only from `SymmetricSolveState.generic_nodes`. The result is written from `assignments` at `:236-237` (`assignments_to_overrides`, `:486-510`).
- Spec 04's Stage 4b calls `solve_attributes` twice per trial with `AttrPruneConfig.attributes`, which spec 04 wires as `attr_cfg.clone()` in `stages.rs`.
- Final starter reconcile: `run_final_audit_stage` (`src/optimizer/finalize.rs:87-146`) calls `solve_attributes_joint` (`src/optimizer/attrs.rs:304-469`) when the target passes and the starter gear fails only on attributes (`starter_failed_on_attributes_only`, `src/optimizer/finalize.rs:297-313`). It moves the starter build's generic nodes (collected at `src/optimizer/attrs.rs:369`, gate at `:370`, solve state at `:396-402`) and copies the result to the target at `:422`. Its config is a second `AttributeSolverConfig` built in `src/optimizer/pipeline.rs:133-136` and passed at `:150`.
- `AttributeSolverConfig` (`src/optimizer/attrs_types.rs:15-31`) has only `strict_ws_pool` and `max_rounds`. `--required` ids are merged into `tree.required` at `src/optimizer/stages.rs:173` (`merge_extra_required`, `src/optimizer/helpers.rs:324-331`).
- `src/optimizer/attrs.rs` is at its ratchet ceiling of 941 lines (`docs/architecture/ratchets.yaml:22`); `attrs_types.rs` has 251 of 450.

## Design

### Decisions

- A node is kept when, in the spec after `--required` is merged, it is in `tree.required`, is allocated (`tree.nodes` or `weapon_set_1..3`), is a generic attribute node (`is_generic_attribute` and not in `tree.attributes.other`), and appears in `tree.attributes.str`, `dex` or `int`. A required node with no explicit choice stays free: the spec does not record what the player picked, so there is nothing to keep.
- `--required` ids are kept like `tree.required`. The CLI documents them as "merged with spec.tree.required", and anchoring a plan with `--required` (spec 06 tried it) means keeping it as it is.
- Enforce it in the two solvers, the only code that changes an existing choice. They keep every generic node in `assignments` (so kept choices are written back unchanged) but only move nodes from a `movable` list that leaves the kept ones out. Every other writer already leaves existing choices alone (see Current behavior), so the kept choice is the input's.
- Build `AttributeSolverConfig` once, in `run_tree_pipeline_stages`, and hand the same value to every attribute stage: Stage 4, the post-split re-solve, spec 04's Stage 4b (through its `attr_cfg.clone()`) and the final starter reconcile. Delete the second config in `pipeline.rs`. A second construction site is how the seed 0 and seed 5 flips happened (the reconcile), so the fix removes it instead of copying the new field into it.
- When kept choices leave a requirement unmet, keep them anyway. A respec is the player's decision. Greedy already counts attribute shortfall in its barrier (`src/optimizer/objective.rs:259-266`), so it adds attribute sources before Stage 4. Whatever remains short shows up in the final audit as Pass 5 `UNMET_ATTRIBUTE_REQUIREMENT` (target gear) or Pass 3 `STARTER_GEAR_RESOURCES_FAILED` (starter gear), the run reports `passed: false`, and spec 05's status line says FAIL. One note names the kept nodes and how to free one.
- Provenance (spec 03) needs no change: a kept node's choice is the same in the input, greedy, attribute-stage and final specs, so its `attribute_by` is `plan`. Spec 03's sidecar example that shows 1140 as `"attribute": "dex", "attribute_by": "starter_reconcile"` can no longer happen.
- Ratchet: move `collect_allocated_generic_nodes` and `build_assignment_map` from `attrs.rs` to `attrs_types.rs` so `attrs.rs` shrinks, then run `make tighten-ratchets`.

### Types and functions

`src/optimizer/attrs_types.rs`:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeSolverConfig {
    pub strict_ws_pool: bool,
    pub max_rounds: usize,
    /// Allocated generic attribute nodes whose Str/Dex/Int choice the attribute solvers never change.
    pub kept_attribute_nodes: BTreeSet<u32>,
}

/// Generic attribute nodes in `spec.tree.required` that `spec` allocates with an explicit Str/Dex/Int choice.
pub fn kept_required_attribute_nodes(graph: &PassiveGraph, spec: &BuildSpec) -> BTreeSet<u32>;

pub(crate) fn collect_allocated_generic_nodes(graph: &PassiveGraph, spec: &BuildSpec) -> Vec<GenericAttrNode>;
pub(crate) fn build_assignment_map(spec: &BuildSpec, generic_nodes: &[GenericAttrNode]) -> BTreeMap<u32, AttributeChoice>;
pub(crate) fn movable_generic_nodes(generic_nodes: &[GenericAttrNode], kept: &BTreeSet<u32>) -> Vec<GenericAttrNode>;
```

- `Default` sets `kept_attribute_nodes` to an empty set; the other defaults stay (`false`, `128`). Keep the existing doc comments on the other two fields.
- `kept_required_attribute_nodes`: for each id in `spec.tree.required`, keep it when it is in `tree.nodes` or `weapon_set_1..3`, `graph.node(id)` has `is_generic_attribute`, `tree.attributes.other` does not contain it, and `tree.attributes.str`, `dex` or `int` contains it.
- `collect_allocated_generic_nodes` and `build_assignment_map` move unchanged from `src/optimizer/attrs.rs:678-725`.
- `movable_generic_nodes` returns `generic_nodes` without the ids in `kept`, in the same order.

Re-export `kept_required_attribute_nodes` through the `pub use super::attrs_types::{...}` list in `src/optimizer/attrs.rs:22-25` and the `pub use attrs::{...}` list in `src/optimizer/mod.rs:40-43`.

### Solver changes (`src/optimizer/attrs.rs`)

`solve_attributes`:

- After `let generic_nodes = ...` (`:68`), add `let movable = movable_generic_nodes(&generic_nodes, &config.kept_attribute_nodes);`. `assignments` and `loaded_base` stay built from all `generic_nodes` (`:69-70`).
- `if !generic_nodes.is_empty()` (`:99`) becomes `if !movable.is_empty()`.
- `SymmetricSolveState { generic_nodes: &movable, ... }` (`:111-117`), `representative_nodes(&movable, ...)` (`:133`) and `eval_attr_trials_batched(sup, &delta_ctx, &movable, ...)` (`:157-164`).
- `generic_nodes_count: generic_nodes.len()` (`:290`) is unchanged; `run_final_audit_stage` gates the reconcile on it (`src/optimizer/finalize.rs:89`).

`solve_attributes_joint`:

- After `let generic_nodes = ...` (`:369`), add `let movable = movable_generic_nodes(&generic_nodes, &config.kept_attribute_nodes);` and change the gate at `:370` to `starter_before.all_requirements_met || movable.is_empty()`.
- `assignments` stays built from all `generic_nodes` (`:381`); `SymmetricSolveState { generic_nodes: &movable, ... }` (`:396-402`).
- `:422` is unchanged: `assignments` holds the kept nodes at their choice.

`eval_attr_trials_batched` and the fast-forward helpers need no change: they only emit a delta for nodes whose committed choice differs from `loaded_base`, and they only pick nodes from `SymmetricSolveState.generic_nodes`.

### Pipeline wiring

- `src/optimizer/stages.rs`: right after `merge_extra_required(&mut working_spec, cfg.extra_required);` (`:173`), compute `let kept_attribute_nodes = kept_required_attribute_nodes(res.graph, &working_spec);`. Move the `AttributeSolverConfig` construction from `:303-306` to just before `if cfg.run_greedy_and_beyond {` and add the field: `AttributeSolverConfig { strict_ws_pool: cfg.strict_ws_pool, kept_attribute_nodes, ..Default::default() }`. Stage 4, the post-split re-solve and spec 04's Stage 4b keep using `attr_cfg`.
- `TreeStagesCompleted` (`src/optimizer/stages.rs:121-130`) gains `pub(super) attr_cfg: AttributeSolverConfig`, filled at the constructor (`:373-393`).
- `src/optimizer/pipeline.rs`: delete `let attr_cfg = AttributeSolverConfig { ... };` (`:133-136`) and its import (`:12`), and pass `attr_cfg: &completed.attr_cfg` at `:150`. `src/optimizer/solve.rs` only reads other fields of `TreeStagesCompleted`; check it still compiles.
- Note: just before `finalize_allocation_order(` (`src/optimizer/stages.rs:364`), when `cfg.record_optimize_notes`, `attr_res` is `Some`, its `final_deficits.all_requirements_met` is false and `attr_cfg.kept_attribute_nodes` is not empty, push exactly: `format!("attribute requirements are still unmet after the attribute stage while keeping the planned Str/Dex/Int choice of required attribute node(s) {:?}; to let optimize choose a node's attribute (a respec in game), remove its id from [tree.attributes]", attr_cfg.kept_attribute_nodes)`. Check the line count: `stages.rs` is 394 lines at `60d5498` plus whatever 03 to 05 add, under the 450 cap.

### Edge cases

- A `--required` id that the input does not allocate: free. The backbone adds it with the class default and the attribute stage chooses.
- An allocated required node with no explicit choice: free (see Decisions). Spec 09 is what records live choices; until then `live.toml` copies them from the plan.
- A node listed under two attributes: `kept_required_attribute_nodes` keeps it, and `normalize_tree_attributes` has already reduced it to the first of str, dex, int before Stage 4, so the kept choice is that one.
- Kept nodes in weapon sets 1 to 3: same rule; the weapon set of a `GenericAttrNode` does not matter for exclusion.
- Radius jewels: `representative_nodes` returns every movable node when `has_radius_jewels`; kept nodes are never probed.
- Every generic node kept: `movable` is empty, `solve_attributes` skips both loops and still renders, verifies and evaluates the spec as it does today with no generic nodes; the reconcile returns its rejected result.
- `solve-tree`: Stage 4 and the post-split re-solve use the same config; there is no reconcile.
- Spec 06 after this lands: optimize output already keeps 1140 and 15507 on Str and 48401 and 10909 on Int, so 06's swap step finds nothing to swap.

## Out of scope

- Recording what the player picked in game (spec 09).
- Teaching greedy to flip existing attribute nodes, or any change to the objective.
- A flag to let optimize change kept choices (see Open questions).
- Guardrails at earlier acts (spec 12).

## Build steps

1. `src/optimizer/attrs_types.rs`: add the field and its default, move the two functions in, add `kept_required_attribute_nodes` and `movable_generic_nodes`. Imports: `BTreeSet`, `BuildSpec`, `PassiveGraph`. No comments except the doc comments above (ADR-0005).
2. `src/optimizer/attrs.rs`: delete the two moved functions, import them, apply the solver changes, extend the re-export list. `wc -l` must be below 941.
3. `src/optimizer/mod.rs`: re-export `kept_required_attribute_nodes`.
4. Add the behavioral test below and run it on the unchanged code: it fails because 1207 and 13397 end on Dex.
5. `src/optimizer/stages.rs` and `src/optimizer/pipeline.rs`: the wiring and the note. The test now passes.
6. `scripts/strip-comments.py check HEAD`, `make tighten-ratchets` (records the smaller `attrs.rs`), then the gates.

## Verification

### Behavioral test

Add `test_optimize_keeps_attribute_choice_of_required_nodes` to `tests/milestone5_tests.rs`, next to `test_optimize_end_to_end_seeded_reproducible_full_audit_and_beats_backbone` (`:46`).

1. `let mut spec = common::clean_act6_warrior_baseline();` then `spec.tree.required = vec![1207, 7721, 13397, 32416];`, remove 1207 and 13397 from `spec.tree.attributes.str`, and set `spec.tree.attributes.int = vec![1207, 13397];`. Both are generic attribute nodes in the baseline tree (`tests/common/mod.rs:619-632`).
2. Run `optimize_spec_with_supervisor` once with the `OptimizeOptions` of the existing test (`:57-68`: seed 20261212, `max_bundle_cost` 6, `max_candidates_per_step` `Some(36)`, `max_main_points` `Some(46)`, anoint `top_n` 5 with `verify_top_with_tier_c`), using the file's `shared_audit_resources` and `common::lock_supervisor()`.
3. Assert, for 1207 and 13397, in both `report.spec.tree.attributes` and `report.attributes.as_ref().unwrap().spec.tree.attributes`: `int` contains the id and `str` and `dex` do not.
4. Assert `report.attributes.as_ref().unwrap().changes_made > 0` and `report.passed`.

Measured today on the CLI analog: Stage 4 moves both nodes from Int to Dex and makes 5 changes in total (the other three are 6015, 8406 and 16168 from Str to Dex); the run passes with FullDPS 2422.9 and TotalEHP 8823.1 in 4.6 s. Expected after the change, unverified: 3 changes, still `passed`, TotalEHP within a few percent of 8823.

Wrong implementations this catches: no keep at all (both nodes end on Dex, as today); dropping kept nodes from the solver's node list and from `assignments` (their choices vanish and `normalize_generic_attributes` gives them the Warrior default, Str); skipping the attribute stage whenever kept nodes exist (`changes_made` is 0). This run does not reach the final starter reconcile (`starter_attribute_reconciled` was false), so a reconcile that ignores the kept set is caught by the end-to-end check (seeds 0 and 5 flip 1140 there today) and prevented by building the config once.

### End-to-end check

```bash
B=target/release/poe2lab; W=/tmp/p11; mkdir -p $W && cp builds/deadeye-dogfood/spec.toml $W/plan.toml
$B optimize $W/plan.toml --json --out $W/s0.toml > $W/s0.json
$B optimize $W/plan.toml --seed 3 --exploration-noise 0.1 --json --out $W/s3.toml > $W/s3.json
$B optimize $W/plan.toml --seed 5 --exploration-noise 0.1 --json --out $W/s5.toml > $W/s5.json
python3 -c 'import json,sys
for s in ("s0","s3","s5"):
    d=json.load(open(f"/tmp/p11/{s}.json")); a=d["spec"]["tree"]["attributes"]; m=d["objective"]["final_metrics"]
    print(s, d["passed"], round(m["boss_full_dps"],1), round(m["total_ehp"],1), [k for k in ("str","dex","int") for n in (1140,15507,48401,10909) if n in a[k]])'
for s in s0 s3 s5; do $B audit $W/$s.toml --milestone act1 --json | python3 -c 'import json,sys; d=json.load(sys.stdin); print(sorted({f["code"] for f in d["findings"] if f["severity"]=="error"}))'; done
$B node 1140 --spec $W/s0.toml --json | python3 -c 'import json,sys; print(json.load(sys.stdin)["provenance"]["reason"]["attribute_by"])'
```

Expected, if `builds/deadeye-dogfood/spec.toml` is still the plan measured above (spec 06 may have rewritten it; then check only the choices):

- Every run prints `['str', 'str', 'int', 'int']` for 1140, 15507, 48401, 10909, and `passed` is true.
- FullDPS and TotalEHP equal today's runs (8267.3 and 7458.2; 10593.1 and 8057.6; 9678.6 and 8531.8), because the solvers move another node of the same attribute instead and the totals do not change. This is unverified for the runs themselves; it rests on the swap check in Evidence and on spec 06's swap measurements. Spec 04's Stage 4b may change the seed 5 tree; then only the choices and `passed` are expected.
- Seeds 0 and 5 still report `starter_attribute_reconciled: true` (the reconcile moves other nodes).
- Each act-1 audit lists only `INSUFFICIENT_MANA_SUSTAIN`, `NEGATIVE_SPIRIT` and `STARTER_GEAR_RESOURCES_FAILED`, with no `UNMET_ATTRIBUTE_REQUIREMENT` or `POB_REQUIREMENT_WARNING`.
- `node 1140` prints `plan`.
- Optimize wall time stays within the 15 to 35 s range; the change removes work from the solvers.

### Gates

`make check`, `make check-full`, `make promises`. No `web/` change.

## Done when

- [ ] `AttributeSolverConfig.kept_attribute_nodes` exists, is built once in `run_tree_pipeline_stages`, and the same value reaches Stage 4, the post-split re-solve, Stage 4b and the final starter reconcile; `pipeline.rs` no longer builds its own config.
- [ ] The deadeye seeds 0, 3 and 5 keep 1140 and 15507 on Str and 48401 and 10909 on Int, and their act-1 audits have no attribute errors.
- [ ] `test_optimize_keeps_attribute_choice_of_required_nodes` failed before the change and passes after it.
- [ ] `src/optimizer/attrs.rs` shrank and its ratchet was tightened; no ratchet went up.
- [ ] `make check`, `make check-full` and `make promises` pass.
- [ ] This spec file is deleted in the commit that lands the test (ADR-0001).

## Open questions

- Should `--required` ids also keep their attribute choice? Recommended: yes, as designed. If the owner wants only the spec's `tree.required` kept, compute the set from `base_spec` before `merge_extra_required` instead; nothing else changes.
- Should an allocated required node without an explicit choice be kept at the class default? Recommended: no. The spec does not know the player's pick, and the class default is a guess.
- Should optimize get a flag that allows changing kept choices when that unlocks a better plan? Recommended: not now. The note names the nodes, and removing an id from `[tree.attributes]` frees that one node for a single run, which keeps every respec a deliberate edit.
