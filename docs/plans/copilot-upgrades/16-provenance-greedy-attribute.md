# 16 Provenance records the attribute of every generic attribute node

- Status: proposed, not started. Source references are at `64d8862`.
- Depends on: nothing.
- Files touched: `src/optimizer/provenance_build.rs`, `tests/milestone5_tests.rs`, this spec, `README.md` in this folder.
- Parallel with: 15, 17, 18, 19, 20.

## Goal

A plan freshly written by `optimize --out` or `solve-tree --out` reports `tree_changed: false` for every node. Today, when greedy (or a Stage 4b refill step) picks a lone generic attribute node as its target, that node's record carries no Str/Dex/Int. The reader then decides the plan was edited after the run: every `node --spec`/`node --char` answer and every UI `Why:` tooltip says the tree changed, and that node's `why` gains a false " (attribute changed to X after the run)".

## Evidence

- None of four end-to-end `optimize` runs on a copy of the deadeye plan (seed 0; seed 3 noise 0.1; seed 7 noise 0.1) picked a lone attribute node as a greedy target, so the bug did not show there. A reviewer fed `node --spec` a sidecar in exactly the shape the greedy branch writes (a `kind: greedy` record for a generic attribute node, with no `attribute`) and got `tree_changed: true`, plus the false suffix on that node's `why`.
- It can happen: when only 1 or 2 points are left and no bundle fits, greedy scores single adjacent small nodes, generic attribute nodes included (`enumerate_adjacent_small_bundles`, `src/optimizer/greedy_frontier.rs:137-185`, called at `src/optimizer/greedy.rs:1009` when `fill_remaining_small_nodes` is on, which is the default at `greedy.rs:328`). That is how the seed-7 Stage 4b refill picked a lone Bow Damage node.

## Current behavior

- `build_provenance` in `src/optimizer/provenance_build.rs` builds one `NodeReason` per allocated node in a single `if … else if` chain (`:342-405`). The closure `attach_attr` (`:321-332`) sets `reason.attribute` and `reason.attribute_by` when the node is a generic attribute node.
- The chain calls `attach_attr` in some branches and not others:
  - It is called for Required from the spec (`:346-351`), Required from the CLI (`:352-357`), weapon-set split (`:360-367`), Travel (`:387-397`) and Backbone (`:398-402`).
  - It is not called for the Greedy target branch (`:371-386`, which also serves Stage 4b refill steps with `source: "attr_prune"`), Quest (`:359`), Ascendancy (`:342-345`) or Unexplained (`:404`).
- The reader's `is_tree_changed` (`src/optimizer/provenance_read.rs:127-140`) compares `rec.attribute` with `spec_node_attribute(spec, nid)` for every allocated node. A generic attribute node whose record lacks `attribute` therefore always counts as changed.

## Design

- Call `attach_attr` once, after the chain builds `reason` and before `nodes.insert(nid, reason)` (`:406`), for every branch. Delete the five per-branch calls. `attach_attr` already does nothing for nodes that are not generic attribute nodes (`is_generic`, `:318`), so Ascendancy and Quest records stay unchanged.
- `attribute_by` for a greedy target comes from `classify_attribute_by` (`:106-140`) with `greedy_entry.is_some()` true and the step's `refill_attrs`, the same inputs the Travel branch passes today. Do not add a new `AttributeBy` variant.
- No schema change: `PROVENANCE_SCHEMA` stays as is, because the field already exists and is optional.

## Out of scope

- How greedy picks targets.
- The sidecar's size (13.0–13.7 KB for 92 entries today, against spec 03's 16 KB budget).
- Rewriting sidecars written before this fix. The owner has none under `builds/` yet.

## Build steps

1. Find a test input where a greedy step targets a lone generic attribute node. Start from `clean_act6_warrior_required_only_spec()` and the options of `test_optimize_records_pick_provenance_and_flags_later_edits` (`tests/milestone5_tests.rs:1038`, seed 20261212, `max_main_points: Some(46)`). Sweep `max_main_points` and the seed in a scratch run until the written `*.provenance.json` has a `kind: "greedy"` record whose node is a generic attribute node. A one-point remainder is the most likely trigger. Record the values; this run will fail on the unchanged code.
2. Change `src/optimizer/provenance_build.rs` as in Design.
3. Add the test below, watch it fail on `64d8862`, then pass.
4. Delete this spec and move it to "Landed" in the README, in the same commit.

## Verification

- **Test:** extend `tests/milestone5_tests.rs`. Either add a second `optimize_spec_with_supervisor` run to `test_optimize_records_pick_provenance_and_flags_later_edits`, or add one test, `test_greedy_attribute_target_keeps_tree_unchanged`, if the extra run would make that test hard to read. Use the input from build step 1 and assert:
  - the greedy record for the attribute node has `attribute == Some(<the written spec's choice>)`;
  - `node_provenance_view` on the unedited written plan reports `tree_changed == false` for that node and for one other node, and that node's `why` has no "changed" suffix.

  It fails on the unchanged greedy branch, and on a fix that records an attribute other than the one the written plan holds, such as the base spec's choice.
- **End to end:** `target/release/poe2lab optimize <copy of the deadeye plan> --json --out <tmp>/out.toml` at seed 0, then `node <id> --spec <tmp>/out.toml --json` for one generic attribute node and one notable. Both must report `tree_changed: false`. Use `--app-log-file` pointed at scratch, and never write under `builds/`.
- **Gates:** `make check`, `make check-full`, `make promises`.

## Done when

- [ ] `attach_attr` is called once for every node record, with no per-branch calls left.
- [ ] The test fails on `64d8862` and passes with the fix.
- [ ] A freshly written plan reports `tree_changed: false` for every node.
- [ ] This spec is deleted and the README lists it under "Landed".

## Open questions

None.
