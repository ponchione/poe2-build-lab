# 24 Attribute choices satisfy every staged act

- Status: proposed, not started. Source references are at `5effca4`; measurements used `target/release/poe2lab` built from `5effca4` on 2026-12-20.
- Depends on: nothing. Specs 22 and 23 change which acts fail for other reasons; this spec's numbers stay valid either way.
- Files touched: a new `src/optimizer/staged_attrs.rs`, `src/optimizer/pipeline.rs`, `src/optimizer/provenance.rs` and `provenance_build.rs` (one `AttributeBy` variant), `tests/milestone5_tests.rs`, this spec, `README.md` in this folder.
- Parallel with: 21, 22, 23.

## Goal

`optimize` chooses Str, Dex or Int on generic attribute nodes so that every earlier act meets its attribute requirements, not only the target act. An attribute choice is permanent once the player allocates the node, so a node allocated in act 2 must serve act 2 and every later act. Today the attribute stage solves for act 6 alone. On the owner's deadeye plan, Poisonburst Arrow is unusable at acts 2 to 4 because Dex falls short, even though act 6 has 80 Str to spare.

## Evidence

`optimize` at seed 0 on a copy of `builds/deadeye-dogfood/spec.toml` (`--out` to a scratch `out.toml`). Its `staged_audits` and per-act `audit --milestone actN` runs on a copy in a directory with no sibling override show:

- act2: `UNMET_ATTRIBUTE_REQUIREMENT` "Dexterity 50 is below ReqDex 57", with PoB2's "You do not meet the Dexterity requirement of Poisonburst Arrow".
- act3: attribute-only failure, Dex 65 against 70 (`attribute_only: true`).
- act4: Dex 75 against 92, alongside resist failures (spec 22).
- act6 passes with Str 137 against 57, Dex 129 against 109 and Int 57 against 54.

The plan's generic attribute nodes in allocation order begin: 1140 Str, 15507 Str, 48401 Int, 10909 Int (the four live picks, locked by spec 11), then 16489 Str, 28556 Str, 59881 Str, 16460 Str, 24825 Int and 29479 Str. Flipping the first non-live Str nodes to Dex on a copy and re-auditing gives:

| Flipped to Dex | act2 | act3 | act4 | act6 | act6 FullDPS / TotalEHP |
|---|---|---|---|---|---|
| none | Dex fails | fails (attributes only) | Dex 75/92 | pass | 8267.3 / 7458.2 |
| 16489, 28556 | Dex passes (only `NEGATIVE_SPIRIT` left, spec 23) | pass | Dex 85/92 | pass | 8267.3 / 7400.1 (−0.8%) |
| plus 59881, 16460 | Dex passes | pass | Dex passes (only resists left, spec 22) | pass | 8267.3 / 7342.0 (−1.6%) |

Spec 12 measured that reordering nodes fixes few act failures. Spec 12's open follow-up said per-act attribute choices would fix the attribute-only ones, and this table confirms it.

## Current behavior

- `solve_attributes` (`src/optimizer/attrs.rs:43`) runs a coordinate descent over every allocated generic attribute node on the target act's spec. It uses PoB2 (`MutateOp::SetAttributeChoice`) to clear deficits, then improves the objective. `AttributeSolverConfig.kept_attribute_nodes` (`src/optimizer/attrs_types.rs:17-24`) holds the live picks it must not change (spec 11, built at `src/optimizer/stages.rs:181,288`).
- The pipeline runs the final audit (`run_final_audit_stage`), then `audit_staged_milestones` (`src/optimizer/pipeline.rs:176-190`; `src/optimizer/staged_audit.rs:91`). Staged audits derive each earlier act with `derive_milestone_variant(spec, None, …)` and only report.
- A derived act keeps the target spec's attribute choice for every node in its prefix, so a choice made for act 6 is the choice at every act.
- `AttributeBy` (`src/optimizer/provenance.rs:132-138`) has `Plan`, `Default`, `Greedy`, `Attributes` and `StarterReconcile`.

## Design

- **New stage**, "Stage 7c staged attribute repair", in `src/optimizer/staged_attrs.rs`. It runs after the first `audit_staged_milestones` call when any staged act has an `ATTRIBUTE_REQUIREMENT_CODES` finding (`src/optimizer/finalize.rs:311`).
- **Loop**, over each failing act A in order:
  1. Read A's deficits from its staged audit: the attribute X and the shortfall k.
  2. Candidates are generic attribute nodes allocated in A's derived prefix, not in `kept_attribute_nodes`, whose current choice is not X.
  3. For each candidate, flip it to X on a working copy and evaluate the target act's objective with the attribute solver's PoB2 path. Pick the candidate with the smallest objective loss under `compare_objective_metrics` (`src/optimizer/attrs_types.rs:305`); break ties by earliest allocation.
  4. Accept the flip only when re-auditing shows that A's shortfall in X shrank, the target act still passes with no new attribute finding, and no act repaired earlier regressed.
  5. Repeat until A has no attribute finding or no candidate helps.
- **After the loop**, re-run the final audit and `audit_staged_milestones` on the repaired spec. The report, status line, provenance and written plan use the repaired spec. Never change a node's choice back for a later act; choices only move toward earlier acts' needs.
- **Provenance:** add `AttributeBy::Staged`. `node --char` and the UI `Why:` line then say, for example, "Dex so Poisonburst Arrow's act2 requirement is met". Record which act forced each flip.
- **Report:** add `staged_attribute_flips` (node, from, to, act) to the full report and the provenance `run`, and add a note with the target act's objective cost. Keep spec 17's compact headline unchanged; its act codes already show the result.
- **Cost:** report the stage's wall time in `timings`. On the deadeye plan expect a handful of flips and well under 10 s.

## Out of scope

- Reordering allocation, and adding or removing nodes.
- Live picks (spec 11's locked nodes) and overrides that set their own tree.
- Spirit and resist failures (specs 23 and 22).
- `solve-tree`, which runs no staged audits.

## Build steps

1. Write `staged_attrs.rs` with the loop above, reusing the attribute solver's PoB2 evaluation and comparator.
2. Wire it into `src/optimizer/pipeline.rs` between the staged audits and the description update. `solve-tree` runs no staged audits today (`audit_staged_milestones` has one caller), so it is out of scope.
3. Add `AttributeBy::Staged` and the report field.
4. Add the test below, watch it fail on `5effca4`, then pass.
5. Run the end-to-end check, then `make promises`.
6. Delete this spec and move it to "Landed" in the README, in the same commit.

## Verification

- **Test:** add `optimize_repairs_attribute_choices_for_earlier_acts` to `tests/milestone5_tests.rs`, next to the spec 12 test (`:198`). Use a plan where an early act fails only on an attribute while the target act has surplus in another attribute. The deadeye shape works: a bow skill whose Dex requirement at act2 exceeds what the early Str nodes leave. Run `optimize_spec_with_supervisor` and assert:
  - no staged act reports `UNMET_ATTRIBUTE_REQUIREMENT`;
  - the target act still passes;
  - every flipped node's provenance has `attribute_by == Staged`, and no `kept_attribute_nodes` entry changed.

  It catches three plausible wrong implementations: flipping live-locked nodes, fixing the early act by breaking the target act, and fixing it only in the staged report while the written plan keeps the old choices.
- **End to end:** `optimize` at seed 0 on a scratch copy of the deadeye plan. Expect:
  - act2, act3 and act4 have no attribute findings;
  - act6 passes with FullDPS 8267.3 and TotalEHP about 7342 or better;
  - the four live picks keep Str, Str, Int, Int;
  - `node 16489 --spec <scratch>/out.toml` explains the Dex choice.

  Never write under `builds/`.
- **Gates:** `make check`, `make check-full`, `make promises`.

## Done when

- [ ] `optimize` returns plans whose earlier acts have no attribute finding when a flip of non-locked nodes can fix it.
- [ ] The target act never fails because of the repair.
- [ ] Provenance explains each staged flip.
- [ ] The test fails on `5effca4` and passes with the change.
- [ ] This spec is deleted and the README lists it under "Landed".

## Open questions

- How much target-act objective may the repair spend? Recommended: any amount while the target act still passes every guardrail. The measured cost is 1.6% TotalEHP and no FullDPS, and the alternative is a main skill the player cannot use for three acts. The note reports the cost so the owner sees it.
