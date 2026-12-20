# 18 Live tree resync keeps socketed jewels

- Status: proposed, not started. Source references are at `64d8862`.
- Depends on: nothing.
- Files touched: `src/ui/live_attributes.rs`, `src/character/live_gear.rs`, `tests/ui_e2e_tests.rs`, this spec, `README.md` in this folder.
- Parallel with: 15, 16, 17, 19, 20.

## Goal

When the owner refunds passives in game and the copilot resyncs the live tree from a PoB2 share code (spec 09's "Resync tree" banner), the live sheet keeps every jewel the owner copied in with Ctrl+C, as long as its socket is still allocated. A code that has its own socketed jewel never makes the resync fail. Spec 09 promised that a resync keeps gear, and jewels are gear.

## Evidence

The owner has no jewels on the deadeye character yet, so this is not live today. It will start to matter at the first socketed jewel. Reading the code at `64d8862` shows two failures:

- **A code with a socketed jewel fails.** The decoded tree's `jewels` map points at item keys from the code's own item list. The live sheet does not have those items, so building the PoB2 XML fails with `UnknownJewelItemKey` and the resync returns an error.
- **A live jewel loses its socket.** A jewel equipped through `/live/equip` with slot `Jewel <node id>` is stored as an item plus an entry in `tree.jewels` (`src/character/live_gear.rs:203-207`). A resync from a code without jewels replaces `tree.jewels` with an empty map, so the jewel's stats silently drop off the live sheet.

No test exercises `POST /api/characters/{slug}/live/tree-resync`: `rg tree-resync tests` finds nothing.

## Current behavior

- The route `POST /characters/{slug}/live/tree-resync` (`src/ui/server.rs:103-106`, handler `post_live_tree_resync` in `src/ui/live_routes.rs:154`) takes `LiveTreeResyncRequest { code, milestone }` (`src/ui/live_routes.rs:86-89`). Without a `code`, it falls back to the pending share code the companion saw.
- `resync_live_tree_sync` (`src/ui/live_attributes.rs:184-247`):
  1. It decodes the code and checks the class.
  2. It loads the live sheet into `candidate_spec`, then sets `candidate_spec.tree = decoded.spec.tree` (`:220`) and the ascendancy.
  3. It checks legality with `validate_tree_inferred`, then calls `validate_live_xml_with_pob`, `replace_confirmed_attributes`, `clear_tree_resync_for` and `finish_live_edit`.
- `apply_live_tree_toggle` (`src/character/live_gear.rs:231`) ends by pruning every tree side map to allocated nodes (`:287-307`): `jewels`, `variants`, `allocation_order` and the four `attributes` lists. A jewel whose socket gets unallocated loses its socket entry, and its item stays in `items`.

## Design

- A resync replaces the passive tree only. Jewels are gear and come from the live sheet.
- In `resync_live_tree_sync`, take the live `tree.jewels` out of `candidate_spec` before replacing the tree, replace the tree, and put the live jewels back. Then prune side maps to allocated nodes, as a tree toggle does.
- Move the pruning block at `src/character/live_gear.rs:287-307` into one function in `live_gear.rs`, for example `pub(crate) fn retain_tree_maps_for_allocated(spec: &mut BuildSpec)`, and call it from both `apply_live_tree_toggle` and `resync_live_tree_sync`. Two callers justify the function. Do not copy the block.
- Ignore the code's own `jewels` map and jewel items. A jewel in the code that the live sheet does not have is not imported; the owner copies it in with Ctrl+C like any other item.
- When a live jewel's socket is not allocated in the resynced tree, drop its socket entry and keep the item, the same as a toggle does today.

## Out of scope

- Importing gear from share codes.
- How the resync banner or the pending-code detection works.
- Jewel radius effects, beyond keeping the socket mapping.

## Build steps

1. Extract the pruning function in `src/character/live_gear.rs` and switch `apply_live_tree_toggle` to it. Behavior must not change; the existing toggle tests still pass.
2. Change `resync_live_tree_sync` as in Design.
3. Add the test below, watch it fail on `64d8862`, then pass.
4. Delete this spec and move it to "Landed" in the README, in the same commit.

## Verification

- **Test:** add `live_tree_resync_keeps_socketed_jewels` to `tests/ui_e2e_tests.rs`, next to `companion_places_logged_attribute_picks_and_resyncs_after_refunds` (`:2520`). Reuse that test's character setup. Then:
  1. Make sure the live tree has a jewel socket allocated, and equip `tests/fixtures/real_gameplay/items/07_rare_sapphire_jewel.txt` through `POST …/live/equip` with slot `Jewel <socket id>`.
  2. Build the share code from a `BuildSpec` with `poe2lab::buildspec::{buildspec_to_xml, encode_share_code}`, as `tests/milestone1_tests.rs:185` does. Start from the live sheet, keep the socket allocated, and socket a different jewel item there under a key the live sheet does not have, so the code carries its own jewel.
  3. POST `…/live/tree-resync` with `{ "code": <code> }`.
  4. Assert the response is 200, the live `tree.jewels` still maps the socket to the live jewel's key, the live item count is unchanged, and the overview's stats still include the jewel. Pick one stat line from the fixture and check that its stat changed when the jewel was equipped in step 1.

  It catches these plausible wrong fixes: keeping the code's jewels (fails XML build or swaps the jewel), clearing jewels (loses the stat), and skipping the pruning (keeps a jewel in an unallocated socket).
- **End to end:** with `make ui-smoke` passing, use a scratch copy of a character directory (never `builds/`) and a UI server started with `--root` on a scratch workspace. Repeat steps 1–3 by hand and check that the Skills & Gear paperdoll still shows the jewel.
- **Gates:** `make check`, `make check-full`, `make promises`, `make ui-smoke`.

## Done when

- [ ] A resync keeps every live jewel whose socket is still allocated, and never fails because the code has a jewel.
- [ ] One pruning function serves both the toggle and the resync.
- [ ] The test fails on `64d8862` and passes with the change.
- [ ] This spec is deleted and the README lists it under "Landed".

## Open questions

None.
