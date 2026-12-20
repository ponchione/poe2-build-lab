# 09 Live attribute and respec capture

- Status: proposed, not started. Line references are at `5c5ed08`. Measurements used `target/release/poe2lab` built at 06:15 ET on 2026-12-20 and the owner's real `Client.txt` (8626 lines, 12 Dec to 19 Dec 2026).
- Depends on: nothing.
- Files touched: `src/character/profile.rs` (new, moved out of `src/character/store.rs`), `src/character/store.rs`, `src/character/live_log_tree.rs` (new, moved out of `src/character/live_gear.rs`), `src/character/live_gear.rs`, `src/character/mod.rs`, `src/character/snapshot.rs` (visibility only), `src/optimizer/mod.rs` (visibility only), `docs/architecture/ratchets.yaml`, `src/ui/companion_passives.rs`, `src/ui/companion_progress.rs`, `src/ui/companion_types.rs`, `src/ui/companion_routes.rs`, `src/ui/live_attributes.rs` (new), `src/ui/live_ops.rs`, `src/ui/live_routes.rs`, `src/ui/server.rs`, `src/ui/mod.rs`, `src/ui/api_types.rs`, `src/ui/api_overview.rs`, `web/panels/live_attribute_picks.js` (new), `web/panels/live_tree_resync.js` (new), `web/panels/companion_view.js`, `web/app.js`, `web/api.js`, `web/live_state.js`, `web/styles.css`, `tests/ui_e2e_tests.rs`.
- Parallel with: 01 to 07 and 08. Specs 08 and 09 can be built in parallel. Both edit a few lines in `src/ui/companion_progress.rs` (`apply_owned_log_events`), `src/ui/api_types.rs` (`OverviewResponse`), `src/ui/api_overview.rs` (`assemble_overview_response`), `web/panels/companion_view.js` (`buildCompanionBannersHtml`), `web/app.js` and `web/live_state.js` (`formatLiveUpdatedToast`); whichever lands second rebases those hunks.

## Goal

Every passive the game logs lands on the live tree, including attribute passives, and the player confirms Str, Dex or Int with one click (the plan's choice preselected) whenever convenient. When the log shows a refund (a passive taken again, or a passive that no longer fits), the workbench says so and the live tree is fixed with one Tree view click or a tree-only resync from a PoB2 code the player copies.

## Evidence

```bash
F="/mnt/e/SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt"
rg -n 'Successfully allocated|You have received|is now level|Achivement' "$F"
rg -c -e 'dealloc|unalloc|Unalloc|Dealloc' "$F"; rg -n -e '[Rr]efund|[Rr]espec' "$F"
target/release/poe2lab eval /tmp/p09/live.toml --json; target/release/poe2lab eval /tmp/p09/live_alldex.toml --json
target/release/poe2lab check-tree /tmp/p09/live.toml --json
```

`/tmp/p09/live.toml` is a copy of `builds/deadeye-dogfood/live.toml`; `live_alldex.toml` is the same file with all four attribute nodes moved into `[tree.attributes].dex`.

### Lines that exist

```
2026/12/19 17:33:40 117982187 f4ab5b1d [INFO Client 20628] Successfully allocated passive skill id: dexterity25, name: Attribute
2026/12/19 18:51:20 122642468 3ef23181 [INFO Client 20628] : You have received 2 Passive Skill Points.
2026/12/19 18:51:20 122642468 3ef23181 [INFO Client 20628] : You have received 2 Weapon Set Passive Skill Points.
2026/12/19 19:27:54 124838812 d0ae25a7 [INFO Client 20628] Achivement stored: FRGemSkull1
2026/12/19 20:14:17 127621421 3ef23181 [INFO Client 20628] : Ptoelma (Ranger) is now level 15
```

The achievement line is the quest-claim signal spec 08 uses; it carries no passive or attribute data.

- 22 allocation lines, 18 of them for Ptoelma: one per level from 2 to 15 (14) and two after each "You have received 2 Passive Skill Points." (18:51:20 and 19:59:26): 14 + 4 = 18, which equals the live tree's 18 points. The log is consistent with no refund so far.
- The allocation line names the node by `stringId` and the generic name "Attribute". `dexterity25` (1140), `dexterity24_` (15507), `dexterity23_` (48401) and `dexterity31` (10909) are all "+5 to any Attribute" nodes (`isAttribute`, options Strength 26297, Dexterity 14927, Intelligence 57022 in `vendor/PathOfBuilding-PoE2/src/TreeData/1_0/tree.json`). The "dexterity" in the id says nothing about the pick.

### Lines that do not exist

- No deallocation, unallocation, refund or respec line: 0 hits for `dealloc|unalloc`; the 2 "refund" and 9 "respec" hits are all global chat (`#Name: ...`).
- No line names the attribute chosen; the only "Strength|Dexterity|Intelligence" hit is chat.
- No line says a passive went into a weapon set; the only "Weapon Set" lines are the two point grants. Whether spending a weapon-set point logs the same "Successfully allocated" line is unverified; the owner has not spent one.

### Why it matters

- The live sheet took the plan's choices: `attributes.str = [1140, 15507]`, `attributes.int = [48401, 10909]`, giving Str/Dex/Int 31/35/17. Nobody confirmed them.
- `live_alldex` (the same four nodes as Dex) gives 21/55/7, Life 326 instead of 346, Mana 122 instead of 142, TotalEHP 503 instead of 531.47, and PoB2 warns "You do not meet the Intelligence requirement of Blight Salvation, Pelt Mantle". One wrong guess changes Life, Mana and gear legality.
- With no planned choice the node is rejected (`src/character/live_gear.rs:354-362`), and every later node that connects through it is rejected as disconnected.
- A refund is invisible: re-taking an allocated node is reported as "already allocated" (`live_gear.rs:346-352`); a node that no longer fits only reaches `last_error` text (`src/ui/companion_passives.rs:30-38`).
- Budget mismatch found on the way: the log grants 2 Passive Skill Points and 2 Weapon Set Passive Skill Points per book, while the repo models Act 1 as 4 points in total (`profiles/milestones.toml` `act1.quest_weapon_set_points = 4`; `check-tree` reports `total_points_cap` 18 = 14 + 4). PoB2 tracks the two separately (`vendor/PathOfBuilding-PoE2/src/Modules/Build.lua:84-93`, `:1020-1058`). See Open questions; this spec does not change the budget.

### What the rules allow

Commit `23bd016` defines the stance: "full ToS-compliant live play loop (no OAuth)" with a "zero-injection" HUD (`WS_EX_TOPMOST|LAYERED|TRANSPARENT|NOACTIVATE`). Allowed sources: reading `Client.txt`, the clipboard after the player presses Ctrl+C, files the player saves, and explicit input in the workbench. Not allowed: game memory, network traffic, injected or automated input, OAuth or account APIs. The HUD is click-through, so it can announce but cannot ask; the question is answered in the workbench.

## Current behavior

- `apply_owned_log_events` (`src/ui/companion_progress.rs:226-279`) keeps allocations with `timestamp >= passive_log_cursor` (`:259-266`; `>=` because several allocations can share one second) and calls `apply_logged_allocations` (`src/ui/companion_passives.rs:16-46`).
- `apply_logged_allocations_inner` (`companion_passives.rs:48-113`) loads `live.toml` and `spec.toml`, calls `apply_logged_passive_allocations` (`src/character/live_gear.rs:329-406`), validates with PoB2, persists, saves the cursor for the last event even when it was rejected (`:103-108`), and broadcasts `live_updated` kind `passive`.
- `apply_logged_passive_allocations` resolves the string id, treats an allocated node as applied (`:346-352`), rejects a generic attribute node unless the plan names its attribute (`:354-362`), takes the pool from the plan, toggles through `apply_live_tree_toggle` (`:237-315`, attribute from the plan at `:272-285` via `find_planned_attr_choice` `:408-418`), and rejects anything `validate_tree_inferred` calls illegal (`:395-403`) with one message for both "not connected" and "over budget".
- Legality fails an attribute node with no choice (`UnassignedAttributeNode`, `src/tree/legality.rs:1269-1279`); codes `DISCONNECTED_NODE`, `PASSIVE_POINTS_OVERSPENT` and `WEAPON_SET_POINTS_OVERSPENT` are at `legality.rs:42-46`.
- The Tree view can set a choice: POST `/live/tree` with `toggle_node.attribute` (`src/ui/live_routes.rs:43-49`, `save_live_tree_sync` `src/ui/live_ops.rs:219-271`). Nothing records that the player chose it.
- The PoB2 code path (POST `/snapshot-clipboard`, `src/ui/companion_routes.rs:194-232`) calls `save_snapshot_with_supervisor` (`src/character/snapshot.rs:316-447`), which replaces all of `live.toml`, gear and skills included.

## Design

### Decisions

1. Never drop a logged allocation for lack of an attribute. Place it with a provisional choice (the plan's, else the class default from `default_attribute_for_class`, `src/optimizer/greedy_support.rs:24-39`; Ranger base 7/15/7 gives Dex) so the path stays connected.
2. Record confirmation, not guesses: `CharacterProfile.confirmed_attribute_nodes` lists nodes whose choice came from the player. Every other allocated attribute node is provisional and listed in the prompt. This also catches the owner's four plan-derived picks without a migration.
3. Ask in the workbench with the provisional choice preselected; announce on the HUD. One submit confirms any number of picks.
4. Detect refunds from the two signals the log gives: a node logged again after the cursor while still on the live tree (it was refunded and re-taken; for an attribute node the choice may have changed, so it becomes provisional again), and a logged node that does not fit (out of sync).
5. Do not add a separate point count. The legality budget already compares allocations with points, and a second count from "You have received" lines would disagree with it (Evidence). Fixing the budget is a separate change.
6. Resync the tree without touching gear: retry the unplaced passives after any Tree view edit, and offer a tree-only import of a PoB2 code the player copies.

### Data

`CharacterProfile` moves with its `default_*` helpers from `src/character/store.rs:32-66` into `src/character/profile.rs` (re-exported from `src/character/mod.rs`; `store.rs` is at its 813-line ratchet) and gains:

```rust
/// Generic attribute nodes whose Str/Dex/Int choice the player confirmed (attribute prompt, Tree
/// view toggle with an attribute, or a PoB2 code import). Other allocated ones are provisional.
#[serde(default, skip_serializing_if = "Vec::is_empty")]
pub confirmed_attribute_nodes: Vec<u32>,
```

`character.toml` example: `confirmed_attribute_nodes = [1140, 15507]`. Writers keep it sorted, deduplicated and limited to allocated generic attribute nodes.

`OverviewResponse` (`src/ui/api_types.rs:191-205`) gains:

```rust
pub unconfirmed_attributes: Vec<UnconfirmedAttribute>,
#[serde(skip_serializing_if = "Option::is_none")]
pub live_tree_out_of_sync: Option<PendingTreeResync>,

#[derive(Debug, Clone, Serialize)]
pub struct UnconfirmedAttribute { pub node_id: u32, pub string_id: String, pub pool: String, pub current: String }
```

`pool` is `set0`, `ws1`, `ws2` or `ws3`; `current` is `str`, `dex` or `int`. Order: position in `tree.allocation_order`, then node id. Owner today: four entries, `{"node_id":1140,"string_id":"dexterity25","pool":"set0","current":"str"}` and so on.

`PendingTreeResync` (`src/ui/companion_types.rs`, held in `CompanionInner.pending_tree_resync: Option<PendingTreeResync>`, session only, like `pending_new_character` at `:22`):

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingTreeResync { pub slug: String, pub timestamp: String, pub passives: Vec<PendingPassive> }
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPassive { pub node_id: u32, pub string_id: String, pub name: String, pub reason: String }
```

`reason` is `not_connected` or `over_budget`.

### Log capture (`src/character/live_log_tree.rs`)

Move `apply_logged_passive_allocations` and `find_planned_attr_choice` out of `live_gear.rs` (418 lines) into `live_log_tree.rs`, make `src/optimizer/mod.rs:20` `pub(crate) mod greedy_support;`, and change the signature:

```rust
pub struct LoggedAllocation { pub string_id: String, pub after_cursor: bool }
pub struct LoggedAllocationOutcome {
    pub applied: Vec<String>,
    pub provisional: Vec<u32>,
    pub reallocated: Vec<u32>,
    pub rejected: Vec<RejectedAllocation>,
}
pub struct RejectedAllocation { pub string_id: String, pub node_id: Option<u32>, pub name: String, pub reason: RejectReason }
pub enum RejectReason { UnknownId, NotConnected, OverBudget }
pub fn apply_logged_passive_allocations(spec: &mut BuildSpec, planned_spec: Option<&BuildSpec>, graph: &PassiveGraph, ms_ctx: &MilestoneContext, allocations: &[LoggedAllocation]) -> LoggedAllocationOutcome;
```

- Already allocated: push to `applied`; if `after_cursor`, also push the node id to `reallocated`.
- Generic attribute node: pass `attribute = find_planned_attr_choice(..)` or the class default to `apply_live_tree_toggle`; on success push the id to `provisional`.
- Illegal after the toggle: restore the spec and classify from `validate_tree_inferred(..).1.violations`: any `PassivePointsOverspent` or `WeaponSetPointsOverspent` gives `OverBudget`, otherwise `NotConnected`.

`apply_logged_allocations_inner` builds `after_cursor = profile.passive_log_cursor.is_some_and(|c| ts.as_str() > c)` (no cursor means first capture, so `false`). After persisting, it loads the profile fresh, removes `provisional` ids and generic attribute ids from `reallocated` out of `confirmed_attribute_nodes`, and saves it together with the cursor. A PoB2 rejection keeps today's `last_error` path. Then:

- SSE `live_updated` kind `passive` as today, plus `"unconfirmed": n` when the batch added provisional picks.
- One HUD toast per batch with provisional or re-taken attribute nodes: `HudToastKind::Info`, `HudTone::Warn`, title "Attribute passive: which did you pick?", subtitle "Recorded as Int (plan)" or "Recorded as Dex (class default)" or "Re-taken: did you change it?", metrics `["Confirm in the workbench"]`, `DEFAULT_HUD_DURATION_MS`.
- `NotConnected` and `OverBudget` rejections set `pending_tree_resync` for the slug (merging with an existing one), broadcast `live_updated` kind `tree_out_of_sync`, and send a HUD toast `HudTone::Warn`, title "Live tree out of sync", subtitle "{name} did not fit: did you refund a passive?", metrics `["Fix it in the workbench"]`. `UnknownId` keeps the `last_error` text.

### Confirming, retrying and resyncing (`src/ui/live_attributes.rs`, `src/ui/live_ops.rs`)

- `POST /api/characters/{slug}/live/attributes`, body `{"choices":[{"node_id":1140,"attribute":"dex"}],"milestone":"act1"}`. Each node must be an allocated generic attribute node and each attribute `str`, `dex` or `int`, else 400. For each choice call `apply_live_tree_toggle` with `allocated: true`, the node's current pool and the attribute. Validate legality and PoB2 once, add the ids to `confirmed_attribute_nodes` and save the profile, then `finish_live_edit` with `{"slug","kind":"attributes","count":n}` and return `OverviewResponse`. Make `finish_live_edit` and `load_live_edit_target` (`live_ops.rs:68`, `:85`) `pub(super)`.
- `save_live_tree_sync`: when a `toggle_node` has `allocated: true` and an `attribute`, confirm that node. Before the legality check, if `pending_tree_resync` names this slug, run `apply_logged_passive_allocations` on the candidate with its passives (`after_cursor: false`); after a successful save drop the placed ones and clear it when empty. So a player who refunded one passive just removes it in the Tree view and the logged replacement appears in the same save.
- `POST /api/characters/{slug}/live/tree-resync`, body `{"code": "..."}` or `{}` to use the companion's pending share code (as `post_snapshot_clipboard` does). Decode with `load_snapshot_buildspec` (`src/character/snapshot.rs:646`, made `pub(crate)` and re-exported), reject a class mismatch with 400, copy `tree` and `character.ascendancy` into the live spec, keep items, skills and config, validate, set `confirmed_attribute_nodes` to every generic attribute node in the new tree, clear `pending_tree_resync`, and `finish_live_edit` with kind `tree_resync`.
- `post_snapshot_clipboard` (`companion_routes.rs:194-232`): after a successful save, set `confirmed_attribute_nodes` from the saved tree and clear `pending_tree_resync`.
- `assemble_overview_response` (`src/ui/api_overview.rs:36-64`) fills `unconfirmed_attributes` from `core.spec`, the graph and the profile, and `live_tree_out_of_sync` from `state.companion.inner` when the slug matches.
- Routes in `src/ui/server.rs:80-120` next to `/live/tree`; request types in `src/ui/live_routes.rs`.

### Workbench UI

Two hosts appended to `buildCompanionBannersHtml` (`web/panels/companion_view.js:8-10`): `data-attr-picks-banner` and `data-tree-resync-banner`, both `class="companion-banner hidden" role="status" aria-live="polite"`. Mount both in `web/app.js` after `wireCompanionWorkbench` (`:278`) and render them in `syncAllPanels` (`:305-329`) from `appState.overview`. Follow `web/panels/companion_new_character.js` for busy handling and `.agents/skills/modern-web-guidance/SKILL.md` for forms.

- `web/panels/live_attribute_picks.js`: `renderAttributePicksHtml(picks, { busy, offline })` and `mountAttributePicksBanner({ host, isOffline, onConfirm, onFocusNode, onToast })` returning `{ render(picks) }`. Badge "ATTRIBUTE PICKS"; text "Client.txt does not log Str/Dex/Int. Check these against your passive tree in game:"; a `<form>` with one `<fieldset>` per pick, `<legend>` "Attribute passive {node_id}" plus a "Show" button (`onFocusNode`, wired to `treeCanvas.focusNode`), and three radios Str, Dex, Int named `attr-{node_id}` with `current` checked. Submit button "Confirm picks", plain button "Later" (hides until the list changes this session). No submit on change. On submit, read the radios with `FormData` and call `onConfirm(choices)`.
- `web/panels/live_tree_resync.js`: `renderTreeResyncHtml(pending, { busy, offline })` and `mountTreeResyncBanner({ host, isOffline, onResync, onFocusNode, onToast })`. Badge "TREE OUT OF SYNC"; text "{names} did not fit on the live tree ({reason}). If you refunded a passive, remove it in the Tree view and it is placed for you. Or copy a PoB2 code of your character and resync the tree." Buttons "Show" (first node), "Resync tree from copied code", "Dismiss" (client side, until the pending timestamp changes).
- States for both: hidden (empty list or null), shown, busy (controls disabled, button text "Saving..."), error (`bad` toast, banner stays), offline (`api.isOffline`, the `--export-html` bundle: plain list, no controls).
- `web/api.js`: `confirmLiveAttributes(slug, body)` and `resyncLiveTree(slug, body)` with `requireWritable`. `web/live_state.js`: `confirmLiveAttributes(choices)` and `resyncLiveTree()` actions that end with `commitLiveOverview`; `formatLiveUpdatedToast` (`:102-129`) gains `attributes` ("Confirmed {count} attribute pick(s)"), `tree_out_of_sync` ("Live tree out of sync: see the banner") and `tree_resync` ("Resynced live tree from PoB2 code").
- `web/styles.css`: fieldset layout inside `.companion-banner` and `accent-color` on the radios.

### Edge cases and what this cannot detect

- Startup catch-up replays the cursor's own second (`>=`), so `after_cursor` uses `>`; two real allocations in the same second as the cursor are not marked re-taken.
- A refund whose point stays unspent is invisible until the point is spent somewhere that does not fit.
- A refund and re-spend that fits inside the budget's slack goes unnoticed: the budget assumes all quest points of the act before the books are read, so before the first book in Act 1 up to 4 extra nodes fit. The live tree then keeps the refunded node.
- The log never says which node was refunded; the player removes it in the Tree view or resyncs.
- Whether a node went into a weapon set: the plan's pool is used, as today.
- The Pathfinder options on attribute nodes (unlocked by 46454) are not offered; the prompt covers Str, Dex and Int.
- `pending_tree_resync` is lost on restart because the cursor has moved past the line; the passive name is still in the companion log.
- If weapon-set point spending logs the same line, the current budget can call it over budget (Open question 1).

## Out of scope

- Changing the passive point budget or weapon-set point model.
- Counting "You have received N Passive Skill Points" lines.
- Inferring attributes from totals the player types in: per-node radios are fewer clicks and exact, while totals also move with gear the sheet may not have.
- Any game input, memory, network or account API source.

## Build steps

1. `src/character/profile.rs` (new), `src/character/store.rs`, `src/character/mod.rs`: move `CharacterProfile`, add the field; run `make tighten-ratchets` so `docs/architecture/ratchets.yaml` lowers `store.rs`.
2. `src/optimizer/mod.rs`, `src/character/live_log_tree.rs` (new), `src/character/live_gear.rs`: move and change `apply_logged_passive_allocations`.
3. `src/ui/companion_types.rs`: `PendingTreeResync`, `PendingPassive`, the inner field and offer and clear helpers.
4. `src/ui/companion_progress.rs`, `src/ui/companion_passives.rs`: `after_cursor`, confirmation bookkeeping, SSE, HUD toasts, pending resync.
5. `src/character/snapshot.rs`, `src/ui/live_attributes.rs` (new), `src/ui/live_ops.rs`, `src/ui/live_routes.rs`, `src/ui/server.rs`, `src/ui/mod.rs`, `src/ui/companion_routes.rs`: routes, retry and confirmation on save and import.
6. `src/ui/api_types.rs`, `src/ui/api_overview.rs`: overview fields.
7. Web files in the order listed under Workbench UI.
8. `tests/ui_e2e_tests.rs`: the test below; watch it fail on the unchanged code, then pass.

## Verification

### Behavioral test

`tests/ui_e2e_tests.rs`, new test `companion_places_logged_attribute_picks_and_resyncs_after_refunds`, built like `companion_adopts_fresh_character_and_offers_to_track_unknown_ones` (`:2204-2366`):

1. Temp workspace and `TestUiServer`; active Ranger profile, level 15, milestone `act1`, no in-game name, no plan fixture; POST `/live/init` `{"mode":"fresh","milestone":"act1"}`; `handle_client_log_event` `LevelUp` for "Ptoelma" (Ranger, 15).
2. Feed the owner's 18 `PassiveAllocated` events with their real 2026/12/19 timestamps: 09:27:13 projectiles15, 09:44:50 projectiles22, 10:06:07 projectiles8, 10:40:25 projectiles14, 11:54:17 ranger_huntress_notable2, 12:52:04 projectiles16, 14:13:53 evasion11, 14:56:22 projectiles23, 17:33:40 dexterity25, 17:59:38 dexterity24_, 19:00:03 dexterity23_, 19:00:08 ranger_huntress_notable1, 19:00:12 dexterity31, 19:16:08 ranged1, 19:47:20 ranged2, 20:00:38 ranged4, 20:00:38 ranged31, 20:14:22 ranged3.
3. Assert `live.toml` holds nodes 56651, 35234, 6789, 4313, 28992, 22795, 13828, 42781, 1140, 15507, 48401, 35987, 10909, 33053, 4844, 58013, 50795, 17726 plus start 50459, with `attributes.dex == [1140, 15507, 48401, 10909]`, and the overview lists those four in `unconfirmed_attributes` with `current == "dex"`.
4. POST `/live/attributes` `{"choices":[{"node_id":1140,"attribute":"str"}]}`: `attributes.str == [1140]`; three unconfirmed left.
5. Feed `dexterity25` at 20:30:00: node count unchanged, 1140 still Str, four unconfirmed again.
6. Feed `dexterity15` at 20:31:00 (node 16460, next to 28992; the 18-point budget is full): `live_tree_out_of_sync.passives[0]` is node 16460 with reason `over_budget`, and 16460 is not on the tree.
7. POST `/live/tree` `{"toggle_node":{"node_id":42781,"allocated":false}}` (Clean Shot, a leaf): the tree has 16460 and not 42781, `live_tree_out_of_sync` is gone, and 16460 is unconfirmed.

It catches: keeping the rejection for attribute nodes without a plan choice (step 3 fails at 14 nodes); placing them silently (step 3 list empty); a confirm route that does not persist confirmation (step 4); treating a re-take as a no-op (step 5); leaving over-budget only in `last_error` (step 6); and no retry after the Tree view fix (step 7).

### End-to-end check

Scratch workspace, never `builds/` (same layout as spec 08):

```bash
R=/tmp/e2e09; mkdir -p $R/builds && cd $R
for p in vendor lua web data profiles overlays .runtime vendor.lock Cargo.toml; do ln -s /home/mitch/source/poe2-build-lab/$p $p; done
cp -r /home/mitch/source/poe2-build-lab/builds/deadeye-dogfood /home/mitch/source/poe2-build-lab/builds/.active builds/
cp "/mnt/e/SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt" $R/Client.txt
/home/mitch/source/poe2-build-lab/target/debug/poe2lab --root $R ui --port 3838 --companion --client-txt $R/Client.txt &
O=http://127.0.0.1:3838/api/characters/deadeye-dogfood
curl -s $O/overview | jq '[.unconfirmed_attributes[].node_id], .eval.headline.str, .eval.headline.dex, .eval.headline.int'
```

1. Start: unconfirmed `[1140, 15507, 48401, 10909]`, Str/Dex/Int 31/35/17.
2. `curl -s -X POST $O/live/attributes -H 'content-type: application/json' -d '{"choices":[{"node_id":1140,"attribute":"str"},{"node_id":15507,"attribute":"str"},{"node_id":48401,"attribute":"int"},{"node_id":10909,"attribute":"int"}]}'`: unconfirmed `[]`, still 31/35/17.
3. `printf '2026/12/19 20:40:00 127700000 3ef23181 [INFO Client 20628] : Ptoelma (Ranger) is now level 16\r\n2026/12/19 20:40:05 127705000 f4ab5b1d [INFO Client 20628] Successfully allocated passive skill id: dexterity15, name: Attribute\r\n' >> $R/Client.txt`: 16460 lands in `attributes.int` (the plan's choice in `spec.toml`), unconfirmed `[16460]`, Int 22 (unverified, PoB2 decides), a HUD toast appears.
4. Append `2026/12/19 20:41:00 127760000 f4ab5b1d [INFO Client 20628] Successfully allocated passive skill id: dexterity25, name: Attribute`: unconfirmed `[1140, 16460]`.
5. Append `2026/12/19 20:42:00 127820000 f4ab5b1d [INFO Client 20628] Successfully allocated passive skill id: ranged32, name: Heavy Ammunition` (node 11826, next to 17726; the 19-point budget is full): `live_tree_out_of_sync` names it with `over_budget`; the banner shows.
6. In the browser at http://127.0.0.1:3838 screenshot the attribute banner (after step 3) and the out-of-sync banner (after step 5). Then remove Clean Shot (42781, a leaf) in the Tree view: the same save places 11826 next to 17726, the out-of-sync banner disappears, and `live.toml` has 11826 and not 42781. Screenshot that state too. Stop the scratch server when done.

Unverified: whether the UI starts on a root without `.git` (else `mkdir -p $R/.git/poe2-verify/logs`), and the exact Int total after step 3.

### Gates

`make check`, `make check-full`, `make promises`, `make ui-smoke`, `make strip-comments`, and the screenshots above, including the offline `--export-html` rendering of both banners (text, no controls).

## Done when

- [ ] Every logged allocation that fits lands on the live tree; attribute nodes get a provisional choice and appear in `unconfirmed_attributes`.
- [ ] The player confirms any number of picks with one submit; confirmation survives restarts in `character.toml`.
- [ ] A re-taken attribute node becomes unconfirmed; a node that does not fit raises the out-of-sync banner and HUD toast and is placed after the player's Tree view fix.
- [ ] Tree-only resync from a copied PoB2 code keeps gear, skills and config.
- [ ] The behavioral test passes and failed before the change; gates pass; `store.rs` ratchet lowered; this spec file is deleted in the same commit.

## Open questions

1. The game grants 2 Passive Skill Points and 2 Weapon Set Passive Skill Points per book, but the repo counts 4 points per act in total. Should the budget follow PoB2's split? Recommended: yes, in its own spec, after the owner spends one weapon-set point in game and checks whether `Client.txt` logs it with the same line; until then the out-of-sync banner says "did not fit", not "refunded".
2. Does PoE2 1.0 have a chat command that prints passive or quest-passive state into `Client.txt`, like PoE1's `/passives`? Recommended: the owner types it once; if it prints, a follow-up can parse it as a zero-click resync, which the rules allow because the player typed it.
3. Should plan-derived picks from a `from_planned` live init show as unconfirmed? Recommended: yes; one "Confirm picks" submit clears them, and the sheet never claims a choice the player did not make.
4. One HUD toast per batch or per pick? Recommended: per batch, so two book points spent in the same second make one toast.
