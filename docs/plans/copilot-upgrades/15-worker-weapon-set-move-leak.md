# 15 Weapon-set moves leave the PoB2 worker's build changed

- Status: proposed, not started. Source references are at `64d8862`; measurements used `target/release/poe2lab` built from `64d8862` on 2026-12-20.
- Depends on: nothing.
- Files touched: `lua/pob2_worker.lua` and/or `lua/pob2_worker_delta.lua` (whichever holds the stale state), `tests/mcp_tests.rs`, this spec, `README.md` in this folder.
- Parallel with: 16, 17, 18, 19, 20. Spec 17 also adds to `tests/mcp_tests.rs`; put this test near the other `what_if` test and rebase if needed.

## Goal

A `what_if` patch that moves an allocated main-tree node into a weapon set, which spec 01 documents as the way to test a weapon-set choice, must leave the persistent PoB2 worker's loaded build exactly as it was. Later rows in the same call and later `what_if` and `sensitivity` calls must report the same numbers a fresh session reports. Today they silently report a build that lacks the moved node, and one of the wrong results says Arcane Alchemy costs 9.48% DPS.

## Evidence

MCP over stdio: `target/release/poe2lab --root <repo> --app-log-file off mcp`, one process, three `tools/call` requests in order, on a copy of `tests/fixtures/regress/shadow_infiltrator_endgame.toml`:

```text
what_if {"spec": "<copy>", "patches": [{"remove": [62984]}]}                     -> base total_ehp 10204.6
what_if {"spec": "<copy>", "patches": [{"add": [{"id": 62984, "weapon_set": 2}]}]}
what_if {"spec": "<copy>", "patches": [{"remove": [62984]}]}                     -> base total_ehp 9436.0
```

The same three calls for each of the fixture's 14 allocated notables, with a fresh worker after each leak:

| Node | Base before the move | Base after the move |
|---|---|---|
| 62984 Mindful Awareness | FullDPS 2115.6, TotalEHP 10204.6, Int 161 | TotalEHP 9436.0 |
| 53941 Shimmering | same | TotalEHP 9929.4 |
| 49220 Flow Like Water | same | FullDPS 2083.6, Int 156 |
| 34233 Flow State | same | FullDPS 2094.2 |
| 36479 Essence of the Storm | same | FullDPS 2113.9 |

The other 9 notables, and the small node 14958 tried in an earlier audit, showed no change. Their stats do not move FullDPS, TotalEHP or attributes on this build, so they probably leak too without it showing.

On a copy of the owner's deadeye plan (gitignored, `builds/deadeye-dogfood/spec.toml`), the base is FullDPS 10701.2, TotalEHP 7043.6, Int 57:

- After moving 32683 Essence of the Mountain: base FullDPS 10595.4, and removing 32683 then shows 0% DPS.
- After moving 37408 Staunching: base TotalEHP 6985.0, and removing 37408 then shows 0% EHP.
- After moving 46224 Arcane Alchemy: base Int 47, and removing 46224 no longer reports the requirement break.
- After moving 53150 Honed Blade: base FullDPS 9686.5. A `sensitivity` call then reports baseline 9686.5.
- Inside one call, `patches: [{add:[{id:53150, weapon_set:2}]}, {remove:[46224]}, {remove:[53150]}]` with `explain: true` shifts every row after the move by −9.48%. "Drop Arcane Alchemy" shows −9.48% DPS, and the explain table loses both zero rows.
- `eval` and `audit` reload the build and stay correct, and an `audit` clears the bad state.

## Current behavior

- `prepare_patch` (`src/optimizer/what_if_patch.rs:120-200`) turns `add {id, weapon_set: 2}` for an allocated node into one Tier A delta entry that has the node in both `remove_nodes` and `add_nodes` with `alloc_mode` 2. The UI preview (`eval_preview_sync`, `src/ui/api_preview.rs:116`) uses the same path.
- `run_batch` in `lua/pob2_worker.lua:1591`:
  - It builds `override.removeNodes` and `override.addNodes` for each entry (`:1599-1653`). An allocated node becomes a pending add only when the same entry also removes it (`:1649-1651`).
  - Before the calc it snapshots `allocMode` and the `WeaponSet` condition tags on `node.modList` (`snapshot_node_ws_conditions`, `:1165-1181`), then sets `allocMode` (`:1744-1752`).
  - After the calc it calls `wipe_calculator_cache()` (`:1861`), then restores `allocMode` and the tags (`:1862-1867`, `restore_node_ws_conditions`, `:1183-1198`).
- PoB2's `calcs.buildModListForNode` (`vendor/PathOfBuilding-PoE2/src/Modules/CalcSetup.lua:197-410`) adds the node's mod tables by reference (`:209`). At `:340-360` it then edits those tables in place: it adds `{type = "Condition", var = "WeaponSet" .. allocMode}` when `allocMode` is not 0, and strips such conditions when it is 0. When small-passive scaling applies (`:260-270`), it edits scaled copies instead.
- The delta engine in `lua/pob2_worker_delta.lua` keeps state across calls on the same loaded build (`delta_state_cache`):
  - `build_node_cache` (`:83-120`) stores, per allocated node, the mod tables `buildModListForNode` returned, plus a flat `base_mod_list`.
  - `wrapped_build_node_list` (`:282-327`) reuses the cached mods for unchanged nodes and rebuilds added nodes through `buildModListForNode` with a shared scratch list.
  - Tiers also hold the base player, enemy and minion databases, per-weapon-set fast envs (`ensure_ws_fast_env`) and `ws_alloc_dirty` (`:274`).
- Hypothesis, unverified: one of these caches keeps the moved node's mods in their weapon-set-2 form. Either a cached table shares identity with the edited one and something re-tags it after the worker's restore, or a cache was built or refreshed while the node had `allocMode` 2. Only the delta path shows the bug, which fits a cache and not `node.modList` itself, since a normal calc with `allocMode` 0 strips stray tags on its own.

## Design

- Fix the root cause in the worker (ADR-0007). Do not force a reload from Rust after weapon-set patches, and do not turn the delta fast path off for every entry that has a node delta. Never edit `vendor/` (ADR-0002).
- The invariant: when a `run_batch` entry returns, every node's `allocMode` and mod tables, and every delta cache (node cache entries and `base_mod_list`, tier databases, weapon-set fast envs), are back to their state before the entry. Two checks follow from it: a batch's rows do not depend on entry order, and a call's base equals a fresh session's base.
- Find the stale state before changing code. Write a throwaway probe, deleted before commit, that runs the moving entry and then compares three things against a fresh load: the `WeaponSet` tags on the moved node's `node.modList`; the mods held for that node in the node cache's `entries`; and the tier's base player database contributions from that node.
- Fix it where it is created. Two candidate fixes:
  - Give PoB2 copies of the moved node's mod tables, so its in-place edit never touches a shared table.
  - Rebuild or invalidate only the cache entry the move touched.
- Choose the fix that keeps weapon-set moves on the delta fast path. Today's warm timings on the deadeye copy are 12–18 ms for a two-patch call and 98–117 ms for `explain`. Keep both within 10% of these, or report the new numbers and the reason in the commit message.
- Cover these entry shapes:
  - a plain node moved from the main tree to weapon set 1 or 2;
  - an attribute-choice node moved with an `attribute` (the pending add's `target_node` is the option table, `:1641`);
  - a variant node moved (`:1620-1633`);
  - a node moved from weapon set 1 to 2;
  - two moves in one entry;
  - removing and re-adding a node at `allocMode` 0, which must stay a no-op;
  - `explain` on a plan that already has weapon-set nodes (the shadow fixture has 4 in set 1 and 4 in set 2).

## Out of scope

- The `what_if` request and response shapes, and the CLI.
- Any change under `vendor/`.
- Delta-engine speedups beyond keeping today's timings.

## Build steps

1. Reproduce on a scratch copy of the shadow fixture with node 62984, then with 49220, which moves both FullDPS and Int. A short Python stdio driver that sends `initialize` and then `tools/call` lines is enough. Keep it outside the repo.
2. Run the probe from Design to find which state stays changed.
3. Fix it in `lua/pob2_worker.lua` or `lua/pob2_worker_delta.lua`. No inline comments (ADR-0005).
4. Add the test below and watch it fail on the unchanged worker, then pass.
5. Re-run the 14-notable scan on the shadow copy: no base may change. Re-run the deadeye-copy checks under Evidence for 32683, 37408, 46224 and 53150.
6. Measure the warm timings from Design.
7. Delete this spec and move it to "Landed" in the README, in the same commit.

## Verification

- **Test:** add `mcp_what_if_weapon_set_move_leaves_loaded_build_unchanged` to `tests/mcp_tests.rs`. It uses the shadow fixture (`fixture_str("regress/shadow_infiltrator_endgame.toml")`, as the `what_if` test at `:1538` does) and one MCP client:
  1. Call `what_if` with `[{remove:[62984]}, {remove:[49220]}]` and record `base` and both rows.
  2. Call `what_if` with `[{add:[{id:62984, weapon_set:2}]}, {remove:[49220]}]`. Assert that the `{remove:[49220]}` row equals the one from step 1.
  3. Call `what_if` with `[{remove:[62984]}]`. Assert that `base` equals step 1's `base` and that the row equals step 1's 62984 row.

  It catches these plausible wrong fixes:
  - restoring only `allocMode`;
  - restoring `node.modList` while the delta node cache stays stale;
  - fixing the next call's base but not later rows in the same batch, or the reverse;
  - forcing a reload in Rust before the next call, which leaves step 2 wrong.
- **End to end:**
  - The 14-notable scan on the shadow copy shows no base changes.
  - On the deadeye copy, the single call `[{add:[{id:53150, weapon_set:2}]}, {remove:[46224]}, {remove:[53150]}]` with `explain: true` gives the "drop Arcane Alchemy" row 0% DPS with `breaks: true`, as a fresh session does.
  - The next call's base is FullDPS 10701.2, TotalEHP 7043.6, Int 57.
  - A `sensitivity` call after a move reports the fresh-session baseline.
- **Gates:** `make check`, `make check-full`, `make promises`.

## Done when

- [ ] The root cause is named in the commit message, with the cache or table that held the stale state.
- [ ] The new test fails on `64d8862` and passes with the fix.
- [ ] The shadow scan and the deadeye-copy checks match a fresh session.
- [ ] Warm `what_if` timings stay within 10% of 12–18 ms (two patches) and 98–117 ms (`explain`), or the commit message gives the new numbers and the reason.
- [ ] No `vendor/` edits, no inline comments, and no Rust-side reload workaround.
- [ ] This spec is deleted and the README lists it under "Landed".

## Open questions

- If the only correct fix costs more than 10% on warm `what_if` timings, should correctness win? Recommended: yes. Wrong numbers that look right are worse than a slower call; record the new timings.
