# 10 Live flask and charm uptime

- Status: proposed, not started. Line references are at `60d5498`, whose code is identical to `5c5ed08`. Measurements used `target/release/poe2lab` built at 06:15 ET on 2026-12-20 (after `c75038b`); `be0ff94` and `5c5ed08` change none of eval, audit, item-eval or the files below. Each eval, audit or item-eval call took about 1 s on a busy machine; timings are not meaningful.
- Depends on: nothing. If spec 09 is not merged yet, build this after it: 09 moves `src/character/live_gear.rs:324-418` into `src/character/live_log_tree.rs` and makes `finish_live_edit` and `load_live_edit_target` (`src/ui/live_ops.rs:68`, `:85`) `pub(super)`, which this spec also needs.
- Files touched: `src/character/live_uptime.rs` (new), `src/character/live_gear.rs`, `src/character/mod.rs`, `src/guardrails/pass2_config.rs` (visibility of one function), `src/copilot/item_eval.rs`, `docs/architecture/ratchets.yaml` (tighten only), `src/ui/live_uptime.rs` (new), `src/ui/live_ops.rs`, `src/ui/live_routes.rs`, `src/ui/server.rs`, `src/ui/mod.rs`, `web/panels/live_uptime.js` (new), `web/panels/live_dialogs.js`, `web/panels/gear_paperdoll.js`, `web/api.js`, `web/live_state.js`, `web/app.js`, `web/styles.css`, `tests/ui_e2e_tests.rs`, `tests/copilot_tests.rs` (three assertions of one existing test, see Design).
- Parallel with: 01 to 07 and 08. Spec 09 edits other hunks of `src/character/live_gear.rs` and lines next to this spec's in `src/character/mod.rs` (re-export list), `src/ui/live_ops.rs`, `src/ui/live_routes.rs`, `src/ui/server.rs`, `src/ui/mod.rs`, `web/api.js` and `web/app.js`. Specs 08 and 09 both edit `web/app.js` and `formatLiveUpdatedToast` in `web/live_state.js`. Land 08 and 09 first; this spec rebases those hunks. Spec 07 edits another section of `web/styles.css`.

## Goal

The live sheet counts a flask or charm only when the player says how long it runs. Equipping one leaves it off, as plans already do; the player turns it on in the live slot dialog with an uptime at or above the guardrail profile's headline threshold, which writes an `uptime_claims` entry that Pass 2 accepts. The owner's Act 1 sheet loses its three Pass 2 errors and shows TotalEHP 495.61 and Cold Resistance 8% until the owner claims the charm.

## Evidence

```bash
mkdir -p /tmp/spec10 && cp builds/deadeye-dogfood/live.toml /tmp/spec10/
B=target/release/poe2lab
$B eval /tmp/spec10/live.toml --json | jq '.outputs | {TotalEHP, ColdResist, ColdMaximumHitTaken, FullDPS}'
$B audit /tmp/spec10/live.toml --json | jq -c '[.findings[] | select(.severity=="error") | "\(.pass) \(.code)"]'
$B item-eval --build /tmp/spec10/live_noflask.toml --item /tmp/spec10/charm.txt --json | jq '.resolved_slot, .weapon_sets[0].resists.cold'
curl -s http://127.0.0.1:3737/api/characters/deadeye-dogfood/overview | jq -c '[.spec.items[] | {slot, active}]'
```

Variants are copies of `live.toml`. `live_noflask` removes the three `active = true` lines; `live_charmoff` and `live_flasksoff` remove one or two of them. `live_charm_full` has the flasks off and the charm on with `[[uptime_claims]] var = "Charm 1"`, `value = true`, `source = { kind = "charm", id = "live_charm_1" }`, `uptime = 0.8`; `live_charm_burst` is the same at `uptime = 0.3`. `live_manaflask` has only `Flask 2` on, with the same claim shape (`var = "Flask 2"`, kind `flask`, id `live_flask_2`, 0.8). `live_badvar` has everything off and a claim `var = "manaOnKill"` citing the bow. `charm.txt` is the raw text of the worn charm.

| Sheet | TotalEHP | Cold res | Cold max hit | Audit errors |
|---|---|---|---|---|
| `live.toml` (charm and both flasks on, no claims) | 531.47 | 33 | 585 | P2 UNCLAIMED_FLASK_OR_CHARM_TOGGLE x3, P3 STARTER_GEAR_RESOURCES_FAILED, P5 NEGATIVE_SPIRIT, P5 INSUFFICIENT_MANA_SUSTAIN |
| `live_noflask` | 495.61 | 8 | 426 | P3, P5 NEGATIVE_SPIRIT, P5 INSUFFICIENT_MANA_SUSTAIN |
| `live_charmoff` (flasks on) | 495.61 | 8 | 426 | P2 x2 and the same three |
| `live_flasksoff` (charm on) | 531.47 | 33 | 585 | P2 x1 and the same three |
| `live_charm_full` | 531.47 | 33 | 585 | P3, P5 x2; no P2 error |
| `live_charm_burst` | eval 531.47, audit headline 495.61 | | | P3, P5 x2; P2 info BURST_CLAIMS_SEPARATED |
| `live_manaflask` | 495.61 | 8 | 426 | P3 (still both codes), P5 NEGATIVE_SPIRIT only |
| `live_badvar` | eval and audit fail: `APPLIED_STATE_MISMATCH (state_id=1): config: unknown config key 'manaOnKill'` | | | |

FullDPS is 172.07 on every row. The NEGATIVE_SPIRIT findings are spec 08's cause and go away when it records quest node 46213.

Item-eval of the charm the player already wears: on `live.toml` it resolves to `Charm 1`, replaces "Sapphire Charm of the Wide" and every delta is 0. On `live_noflask` it resolves to the empty `Charm 2` although the belt has one charm slot (`CharmLimit` 1), evaluates it active, and reports Cold 8 to 33 and TotalEHP 495.61 to 531.47: a phantom +35.86 EHP. With `--slot "Charm 1"` and a Normal Sapphire Charm on `live_noflask`, both sides are toggled on and the cold delta is 0.

### Root cause

- `apply_live_equip_mutation` (`src/character/live_gear.rs:201-215`) sets `active` for every flask, and for a charm while fewer than `max(charm_limit, 1)` charms are active, and writes no claim. The owner's three items came from Ctrl+C equips (spec 08 traced the app log).
- Every other writer keeps them off: the deadeye `spec.toml` and `spec.act1.toml` have no `active` on `flask-life`, `flask-mana` or `charm-freeze` and `uptime_claims = []`; the regress fixtures write `active = false`; Pass 3 starter gear (`src/guardrails/pass3_starter_gear.rs:386`, `:524`) and the optimizer (`src/optimizer/greedy_support.rs:269`) write `active: false`. The plan's freeze answer (`[[answers]] kind = "charm"`) passes Pass 4 without being active (`src/guardrails/pass4_ailments.rs:172-212` checks only that the charm sits in a slot within the charm limit).
- All 35.86 EHP and the 25% cold come from the charm, a Sapphire Charm of the Wide: "+25% to Cold Resistance", "Lasts 4 Seconds", "Used when you take Cold damage from a Hit". It is not a Thawing Charm. The flasks change no number on this sheet: PoB2 adds Life or Mana recovery for an active flask only when its effect is not removed at full (`vendor/PathOfBuilding-PoE2/src/Modules/CalcPerform.lua:1811-1839`); otherwise it sets the flask conditions and applies the flask's own buff mods. Once claimed, a mana flask still counts as Pass 5 mana sustain (`live_manaflask`, via `src/guardrails/pass5_sustain.rs:84-90`).
- Nothing lets the player state an uptime: no route, CLI or MCP tool writes `uptime_claims` (`rg uptime_claims src/ui src/mcp src/cli web` finds nothing; `src/character/store.rs:279` only initializes it).
- The workbench cannot show the off state: `ItemSpec.active` is skipped when false (`src/buildspec/schema.rs:445-447`), so the overview has no `active` key for off items (the GET above returns `null` for the ten other items), while `web/panels/gear_paperdoll.js:120`, `:286` and `:291` test `item.active === false`.

## Current behavior

- `equip_live_item_sync` (`src/ui/live_ops.rs:155-217`) loads the live XML, asks PoB2 for `valid_slots` (`:180-188`), resolves the slot (`:189`), applies `apply_live_equip_mutation` (`:191`), validates with PoB2 (`:192`) and persists through `finish_live_edit` (`:68-83`). Unequip calls `apply_live_unequip_mutation` (`src/character/live_gear.rs:221-227`); both remove the old item with `remove_slot_item_inner` (`:154-173`), which leaves claims untouched. `make_unique_item_key` (`:112-129`) hands the same `live_<slot>` key to the next item in that slot, so a leftover claim would back a different item.
- Pass 2 (`src/guardrails/pass2_config.rs:285-320`) fails every active flask or charm without a claim matched by `claim_matches_item` (`:415-432`). Claims are checked at `:155-225` and their source at `:378-413` (kinds `flask` and `charm` need the cited item equipped, `:408-410`). A valid claim under `profile.config.headline_min_uptime` is burst-only: Pass 2 builds a headline spec with that item off (`:322-349`), which the audit evaluates for headline numbers (`src/guardrails/mod.rs:336-354`).
- Thresholds: balanced 0.75, relaxed 0.80, active 0.65 (`profiles/guardrails.toml:21`, `:161`, `:301`).
- `build_effective_config` (`src/buildspec/xml.rs:663-704`) writes each claim's `var` into PoB2's config inputs except vars that start with `Flask ` or `Charm ` (`:684-690`, case-sensitive). `item.active` becomes `<Slot active="true">` (`:470-471`).
- PoB2 applies at most `CharmLimit` active charms, in slot order, counting only active ones (`CalcPerform.lua:2003`, `:2062-2073`); `IsItemValidForSlot` offers `Charm 2` and `Charm 3` even with a one-slot belt (measured above).
- The overview (`src/ui/api_overview.rs:164-196`) reuses the audit's eval only when the audit's headline spec equals the live spec; when Pass 2 splits a burst claim it evaluates the live spec as written, so the sheet shows the burst numbers (`live_charm_burst`).
- Item-eval toggles an off flask or charm on for the candidate and, when the slot is occupied, for the baseline too (`src/copilot/item_eval.rs:363-417`). `build_slot_plan` orders charm slots by `(some charm active and this slot off, occupied or not, index)` (`:1119-1136`); with no charm active it prefers empty slots, including slots beyond the belt.

## Design

### Decisions

1. One rule for plan and live sheets: a flask or charm is off unless an uptime claim at or above the profile's `headline_min_uptime` backs it. Plans, starter gear and Pass 2 already follow it; live equip is the one writer that breaks it, so fix the writer and keep the guardrail.
2. Same default for every type. Life and mana flasks change no number here when on, and charms trigger on conditions (cold hit, freeze) whose uptime only the player knows. No per-type guess.
3. The player claims in the live slot dialog through a new `POST /live/uptime`, which writes one canonical claim per slot and sets `active`; "Turn off" removes it. An uptime under the threshold is rejected: it would change no headline number, and the overview would show the burst numbers instead.
4. A claim follows the item. Re-copying the same item (same name) keeps it; a different item, an unequip or a replace removes it. Re-copying an item without a claim turns it off, so a Scan Gear pass also repairs old sheets such as the owner's. No migration code.
5. A charm claim for a slot beyond the belt's charm slots is rejected: the game cannot use that charm, but PoB2 would apply it while lower charms are off.
6. Item-eval ranks charm slots beyond the belt's charm limit last, so the off-by-default sheet does not report the phantom upgrade measured above.

### Claim shape

```toml
[[uptime_claims]]
var = "Charm 1"
value = true
source = { kind = "charm", id = "live_charm_1" }
uptime = 0.8
```

- `var` is the item's slot string exactly as stored (`Flask 1`, `Flask 2`, `Charm 1` to `Charm 3`). `claim_matches_item` matches it (`pass2_config.rs:425`), and it is the only matching form that `build_effective_config` keeps out of PoB2's config; `flask:<key>` or `use<slot>` would reach PoB2 as unknown config keys and fail like `live_badvar`.
- `source.kind` is `flask` or `charm` from the slot and `source.id` is the item key; measured on `live_charm_full` and `live_manaflask`, Pass 2 verifies it. `value = true` never reaches PoB2.

### Character layer

New `src/character/live_uptime.rs`; re-export `apply_live_uptime_claim` from `src/character/mod.rs:19-23`:

```rust
/// Turns the flask or charm in `slot` off (`None`) or on with the uptime the player claims, replacing
/// every claim that already backs that item. Returns the item's display name.
pub fn apply_live_uptime_claim(spec: &mut BuildSpec, slot: &str, uptime: Option<f64>) -> Result<String>;
pub(crate) fn slot_uptime_claim(spec: &BuildSpec, slot: &str) -> Option<f64>;
pub(crate) fn clear_slot_uptime_claims(spec: &mut BuildSpec, slot: &str);
```

- Find the item by slot case-insensitively, as `remove_slot_item_inner` does (`live_gear.rs:162-171`), and match claims with `claim_matches_item`, changed from `fn` to `pub(crate) fn` (`pass2_config.rs:415`; no line added, the file sits at its 644-line ceiling).
- `apply_live_uptime_claim` bails when `is_flask_or_charm_slot` (`src/guardrails/types.rs:270`) is false, when the slot is empty, when the stored slot does not start with `Flask ` or `Charm ` exactly (a hand-edited lowercase slot would leak into PoB2's config), or when `uptime` is not finite in `(0, 1]`. Then it removes the item's claims, sets `active = uptime.is_some()` and pushes the claim for `Some`. The route checks the profile threshold.
- `clear_slot_uptime_claims` does nothing for slots that are not flask or charm slots or are empty.

`src/character/live_gear.rs`:

- `remove_slot_item_inner` (`:154-173`): for non-jewel slots call `clear_slot_uptime_claims(spec, slot)` before removing the item.
- `apply_live_equip_mutation` (`:175-219`) returns `Result<Option<String>>`. Before the removal: `let kept = slot_item_raw(spec, slot).filter(|old| display_name_from_header(old) == display_name_from_header(raw_item)).and_then(|_| slot_uptime_claim(spec, slot));`. Delete `:201-215` and push the item off. After the push: `if let Some(u) = kept { apply_live_uptime_claim(spec, slot, Some(u))?; }`, which rewrites the claim to the new key.
- `live_item` (`:140-152`) loses its `active` parameter; both callers pass false.
- `src/ui/live_ops.rs:191`: map the new error with `.map_err(|e| ApiError::BadRequest(format!("{e:#}")))?`.

### Route

`POST /api/characters/{slug}/live/uptime`, registered after `/live/equip` (`src/ui/server.rs:93`). Request type and async handler go in `src/ui/live_routes.rs` after `LiveEquipRequest` (`:21-28`) and `post_live_equip` (`:79-88`):

```rust
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct LiveUptimeRequest { pub slot: String, pub uptime: Option<f64>, pub milestone: Option<String> }
```

Bodies: `{"slot":"Charm 1","uptime":0.8,"milestone":"act1"}` or `{"slot":"Flask 1","uptime":null}`. Response: `OverviewResponse`, like `/live/tree`.

New `src/ui/live_uptime.rs` with `pub(crate) fn set_live_uptime_sync(state: &AppState, slug: &str, body: LiveUptimeRequest) -> Result<OverviewResponse, ApiError>`, built like `equip_live_item_sync`:

1. `state.lock_live_writes()`; `load_live_edit_target` (make it and `finish_live_edit` `pub(super)`); load `live.toml`; `ms_ctx.strip_milestone_env_config`.
2. `min = state.resources().guardrails.get(&profile.guardrail_profile)?.config.headline_min_uptime`. For `Some(u)` with `u` not finite, `u < min` or `u > 1.0`: 400 "Uptime 50% is below the balanced profile's 75% headline threshold; leave it off" (or "cannot exceed 100%").
3. For a charm slot with `Some`: render the current XML, `lock_ready_supervisor`, `ensure_loaded_xml`, `valid_slots(&item.raw)` as `live_ops.rs:180-188` does, and when `parse_charm_slot_index(slot)` (`types.rs:276`) exceeds `valid.charm_limit`, 400 "Charm 2 is beyond your belt's 1 charm slot". Release the supervisor before step 5.
4. `apply_live_uptime_claim`, 400 on error.
5. `validate_live_xml_with_pob(state, &spec, &ms_ctx, "live uptime claim")` (`live_ops.rs:27-46`).
6. `finish_live_edit` with SSE `live_updated` `{"slug","kind":"uptime","slot","item_name","uptime"}`; `uptime` is `null` when off.

Unknown character or missing `live.toml`: 404 from `resolve_live_spec`. Every other failure: 400.

### Item-eval charm slots

- In `build_slot_plan` (`src/copilot/item_eval.rs:1119-1136`) put `charm_slot_index(s).is_some_and(|i| i > usize::from(valid_info.charm_limit))` first in the sort key. A charm candidate then compares against the charm worn within the belt's slots (both toggled on), then an empty slot within them, and only then a slot the belt lacks.
- `item_eval.rs` sits at its 1264-line ceiling. Compute the active charm count once in `fn active_charm_count(spec: &BuildSpec, valid_info: &ValidSlotsResult) -> usize`, called from `:350-361` and `:1120-1127`, so the file shrinks; run `make tighten-ratchets`.
- `item_eval_inactive_charm_scans_empty_slots_and_computes_active_deltas` (`tests/copilot_tests.rs:1333`) expects the Ruby Charm in `Charm 3`, a slot its fixture belt ("Has 2 Charm Slots") does not have. Change `:1365` to `"Charm 1"`, `:1366` to the replaced Thawing Charm's display name and `:1372` to `["Charm 2", "Charm 3"]`. The +25% fire overcap assertions stay. The exact replaced name is unverified until run.

### Workbench UI

Read `.agents/skills/modern-web-guidance/SKILL.md` and its `forms` guide first: `<fieldset>` with `<legend>` first, `type="button"` on the secondary button, an actionable submit label, `:user-invalid` styling, and disable controls only after a valid submit.

- New `web/panels/live_uptime.js` exports `describeLiveUptime({ slot, item, overview })` and `formatLiveUptimeStatus(desc)`. It returns `null` unless `slot` matches `/^(Flask|Charm) \d$/` and `item` exists; else `{ state, pct, minPct, profile }`. `state` is `off` when `!item.active`, `unclaimed` when `overview.audit.pass2_config.unclaimed_flask_or_charm_slots` contains `` `${item.key} (${item.slot})` `` (measured format `live_charm_1 (Charm 1)`), else `claimed`. `pct` is the rounded percent of the claim in `overview.spec.uptime_claims` whose `var === item.slot`, else `null`; `minPct` is `Math.round(headline_min_uptime * 100)` or `null` without an audit; `profile` is `overview.character.guardrail_profile`.
- Status texts: off "Off on the live sheet: its effect is not counted."; claimed "On: counted at 80% uptime (your claim)." or, with no canonical claim, "On: backed by an uptime claim in live.toml."; unclaimed "On without an uptime claim, so Pass 2 fails (UNCLAIMED_FLASK_OR_CHARM_TOGGLE). Turn it off or claim its uptime." Help text: "Count it only if it runs at least 75% of fight time (balanced profile). A claimed life or mana flask also counts as sustain in the resource checks."
- `web/panels/live_dialogs.js`: `mountLiveDialogs(host, { onInitLive, onEquipLive, onTestSlot, onSetUptime })` (`:177`). In the slot dialog, before the equip form (`:219`), add a sibling `<form class="modal-form live-uptime-form" data-live-uptime-form hidden>` (a separate form, so Enter in its field never submits the equip form) holding `<fieldset><legend>Uptime in fights</legend>`, the status `<p id="live-uptime-status">`, a labelled `<input type="number" name="uptime_pct" max="100" step="1" required aria-describedby="live-uptime-status live-uptime-help">`, the help `<p id="live-uptime-help">`, an error `<div class="form-error hidden" role="alert" data-live-uptime-err>`, `<button type="button" data-live-uptime-off>Turn off</button>` and `<button type="submit" class="btn btn-sm btn-gold">`.
- `openSlotActionDialog({ slot, item, overview })` (`:342-360`) hides the form when `describeLiveUptime` returns `null`; else it fills status and help, sets `min` to `minPct ?? 1` and `value` to `pct ?? minPct`, hides "Turn off" in the `off` state, and labels submit "Count it at this uptime" (off, unclaimed) or "Save uptime" (claimed).
- Submit: `preventDefault`, return unless `form.reportValidity()`, then disable the input and both buttons, set the submit text to "Saving...", `await onSetUptime({ slot, uptime: Number(value) / 100 })` and close the dialog. "Turn off" sends `uptime: null` the same way. On error, write the message into the error element, re-enable the controls and keep the dialog open.
- `web/app.js:227`: `onOpenSlotDialog: (ctx) => liveDialogs?.openSlotActionDialog({ ...ctx, overview: appState.overview })`; `:246-253`: add `onSetUptime: (body) => liveActions.setLiveUptime(body)`.
- `web/api.js` after `equipLiveItem` (`:192-197`): `setLiveUptime(slug, body)` with `requireWritable('Setting flask or charm uptime')`. `web/live_state.js` after `equipLive` (`:176-191`): `setLiveUptime({ slot, uptime })` that ends with `commitLiveOverview` and a `good` toast "Charm 1 counted at 80% uptime" or "Flask 1 off on the live sheet"; `formatLiveUpdatedToast` (`:102-129`) gains `kind === 'uptime'` with the same texts.
- `web/panels/gear_paperdoll.js`: a local `isSwitchedOffFlaskOrCharm(item)` (`/^(flask|charm) /i` on `item.slot` and `!item.active`) replaces the three `active === false` tests, so off flasks and charms show the existing dimmed `is-inactive` slot and "Inactive" card badge.
- `web/styles.css`: layout for `.live-uptime-form fieldset` and `.live-uptime-form input:user-invalid` in the error color `.form-error` uses.

UI states: hidden (not a flask or charm slot, or empty); off; claimed; unclaimed (the owner's sheet today); busy; error. In the offline `--export-html` bundle slots are not editable (`web/panels/skills_gear.js:131`), so the dialog never opens and the only change is the dimmed off items.

### Edge cases

- No belt charm slot (`charm_limit` 0): equip used to turn the first charm on anyway (`max(1)` at `:215`); now it stays off and a claim is rejected.
- A profile switch that raises the threshold above an existing claim turns it into a burst claim; the overview then shows the item on (decision 3). The dialog shows the claimed percent and the new minimum, so saving again fixes it.
- Hand-written claims in other `var` forms: Pass 2 accepts them, and the route, replace and unequip remove them through the same matcher; the dialog shows "backed by an uptime claim".
- `from_planned` init (`src/character/live_edit.rs:134-168`) copies plan items and claims; plans keep flasks off, so nothing changes there.
- A PoB2 code import (`src/character/snapshot.rs:316-447`) writes PoB2's own flags (`xml.rs:1255-1268`); Pass 2 flags unclaimed ones and the dialog fixes each in one click.

## Out of scope

- Charge economy: how often kills refill flasks or trigger charms. PoB2 reports `ManaFlaskChargeGen` 0 here and models no charge gain from kills.
- Burst claims from the UI, and making the overview show the audit's headline numbers when Pass 2 splits burst claims.
- Whether Pass 5 should count a claimed mana flask as full mana sustain regardless of the gap (spec 14, Open question 3).
- Changing PoB2 code imports, and claim tools for the CLI or MCP.

## Build steps

1. `src/guardrails/pass2_config.rs`: `claim_matches_item` becomes `pub(crate)`.
2. `src/character/live_uptime.rs` (new) and `src/character/mod.rs`: the three functions and the re-export.
3. `src/character/live_gear.rs` and `src/ui/live_ops.rs:191`: claims cleared on removal, equip writes off and keeps same-item claims, `live_item` loses `active`, `Result` return.
4. `src/ui/live_ops.rs` (visibility), `src/ui/live_uptime.rs` (new), `src/ui/mod.rs`, `src/ui/live_routes.rs`, `src/ui/server.rs`: the route.
5. `src/copilot/item_eval.rs` and `tests/copilot_tests.rs:1365-1372`: charm slot order and the shared count; `make tighten-ratchets`.
6. `web/api.js`, `web/live_state.js`, `web/panels/live_uptime.js` (new), `web/panels/live_dialogs.js`, `web/app.js`, `web/panels/gear_paperdoll.js`, `web/styles.css`.
7. `tests/ui_e2e_tests.rs`: the test below; watch it fail on the unchanged code, then pass.

## Verification

### Behavioral test

`tests/ui_e2e_tests.rs`, new test `live_flasks_and_charms_stay_off_until_the_player_claims_uptime`, built like the `live-e2e` gear test at `:3299-3635`:

1. `create_temp_workspace`; `create_character` slug `uptime-e2e`, class Ranger, level 15, milestone `act1`, profile `balanced`, `activate: true`; `TestUiServer::start`; POST `/live/init` `{"mode":"fresh","milestone":"act1"}`.
2. POST `/live/equip` three items: `BELT` (no slot), `MANA_FLASK` with `"slot":"Flask 2"`, `CHARM` with `"slot":"Charm 1"` (texts below; all three parsed with the measured binary, and the belt gives `CharmLimit` 1).
3. Assert in `live.toml` that `Flask 2` and `Charm 1` have `active == false` and `uptime_claims` is empty; GET `/overview` has no finding with code `UNCLAIMED_FLASK_OR_CHARM_TOGGLE`. Keep `cold_off = eval.raw_outputs.ColdResist` and `ehp_off = eval.headline.total_ehp`.
4. POST `/item-eval` `{"raw_text": CHARM}`: `report.resolved_slot == "Charm 1"` and `report.weapon_sets[0].resists.cold.delta == 0`.
5. POST `/live/uptime` `{"slot":"Charm 1","uptime":0.5}`: status 400; `live.toml` unchanged.
6. POST `/live/uptime` `{"slot":"Charm 1","uptime":0.8}`: 200; `Charm 1` active; `uptime_claims` is exactly `[{var:"Charm 1", value:true, source:{kind:"charm", id:"live_charm_1"}, uptime:0.8}]`; the response's `ColdResist == cold_off + 25`, `total_ehp > ehp_off`, and no error finding from pass 2.
7. POST `/live/equip` `CHARM` again: still active, same claim. POST `/live/equip` `NORMAL_CHARM` with `"slot":"Charm 1"`: inactive, `uptime_claims` empty.
8. POST `/live/uptime` `{"slot":"Charm 1","uptime":0.9}`, then unequip `Charm 1`: `uptime_claims` empty and the overview has no `INVALID_CLAIM_SOURCE`.

```text
BELT = "Item Class: Belts\nRarity: Normal\nLinen Belt\n--------\nItem Level: 8\n--------\nHas 1 Charm Slot (implicit)\n"
MANA_FLASK = "Item Class: Mana Flasks\nRarity: Normal\nGreater Mana Flask\n--------\nRecovers 90 Mana over 2.50 Seconds\nConsumes 10 of 70 Charges on use\nCurrently has 70 Charges\n--------\nRequires: Level 10\n--------\nItem Level: 10\n"
CHARM = "Item Class: Charms\nRarity: Magic\nSapphire Charm of the Wide\n--------\nLasts 4 Seconds\nConsumes 20 of 50 (augmented) Charges on use\nCurrently has 50 Charges\n+25% to Cold Resistance\n--------\nRequires: Level 5\n--------\nItem Level: 7\n--------\n{ Implicit Modifier }\nUsed when you take Cold damage from a Hit\n--------\n{ Suffix Modifier \"of the Wide\" (Tier: 6) }\n26(23-30)% increased maximum Charges\n"
NORMAL_CHARM = "Item Class: Charms\nRarity: Normal\nSapphire Charm\n--------\nLasts 4 Seconds\nConsumes 20 of 40 Charges on use\nCurrently has 40 Charges\n+25% to Cold Resistance\n--------\nRequires: Level 5\n--------\nItem Level: 7\n--------\n{ Implicit Modifier }\nUsed when you take Cold damage from a Hit\n"
```

It catches: keeping today's equip default (step 3); a route that sets `active` without a claim, or writes a claim `var` PoB2 receives as config (step 6, which then fails like `live_badvar`); ignoring the profile threshold (step 5); the phantom charm upgrade (step 4); dropping the claim on a re-copy, keeping it for a different item, or leaving it after an unequip (steps 7 and 8).

### End-to-end check

On a scratch workspace, never on `builds/`, with the same layout as spec 08:

```bash
R=/tmp/e2e10; mkdir -p $R/builds && cd $R
for p in vendor lua web data profiles overlays .runtime vendor.lock Cargo.toml; do ln -s /home/mitch/source/poe2-build-lab/$p $p; done
cp -r /home/mitch/source/poe2-build-lab/builds/deadeye-dogfood /home/mitch/source/poe2-build-lab/builds/.active builds/
/home/mitch/source/poe2-build-lab/target/debug/poe2lab --root $R ui --port 3838 &
O=http://127.0.0.1:3838/api/characters/deadeye-dogfood
S='{ehp: .eval.headline.total_ehp, cold: .eval.raw_outputs.ColdResist, on: [.spec.items[] | select(.active) | .slot], claims: [.spec.uptime_claims[] | "\(.var) \(.uptime)"], errs: [.audit.findings[] | select(.severity=="error") | "\(.pass) \(.code)"]}'
curl -s $O/overview | jq -c "$S"
for s in "Flask 1" "Flask 2" "Charm 1"; do curl -s -X POST $O/live/uptime -H 'content-type: application/json' -d "{\"slot\":\"$s\",\"uptime\":null}" | jq -c "$S"; done
curl -s -X POST $O/live/uptime -H 'content-type: application/json' -d '{"slot":"Charm 1","uptime":0.8}' | jq -c "$S"
curl -s -X POST $O/live/uptime -H 'content-type: application/json' -d '{"slot":"Flask 2","uptime":0.8}' | jq -c "$S"
```

Expected (numbers from the Evidence variants): start 531.47, cold 33, three items on, P2 x3, P3, P5 NEGATIVE_SPIRIT, P5 INSUFFICIENT_MANA_SUSTAIN. After the three offs: 495.61, cold 8, nothing on, no P2 error, P3 and P5 x2 remain. Charm at 0.8: 531.47, cold 33, no P2 error. Mana flask at 0.8: P5 INSUFFICIENT_MANA_SUSTAIN gone, P3 still lists it (measured with the charm off; with the charm on it is unverified but independent). An uptime of 0.5 returns 400. Then open http://127.0.0.1:3838, take screenshots of the slot dialog in the unclaimed state (on a fresh copy), the off and claimed states, the dimmed paperdoll and the `--export-html` bundle. Unverified: whether the UI starts on a root without `.git` (else `mkdir -p $R/.git/poe2-verify/logs`). Stop the scratch server when done.

### Gates

`make check`, `make check-full`, `make promises`, `make ui-smoke`, `make strip-comments`, `make tighten-ratchets` after step 5, and the screenshots above.

## Done when

- [ ] Equipping a flask or charm on the live sheet leaves it off and writes no claim; plans are unchanged.
- [ ] `POST /live/uptime` turns a flask or charm on only with a canonical claim at or above the profile threshold and within the belt's charm slots, and turns it off by removing the claim.
- [ ] Re-copying the same item keeps its claim; another item, replace or unequip removes it.
- [ ] Item-eval of a worn charm on an off-by-default sheet reports no delta.
- [ ] The slot dialog shows the off, claimed and unclaimed states and the paperdoll dims off items, also in the offline bundle.
- [ ] The behavioral test passes and failed before the change; gates pass; `item_eval.rs` ratchet lowered; this spec file is deleted in the same commit.

## Open questions

1. Is changing the expectation of `item_eval_inactive_charm_scans_empty_slots_and_computes_active_deltas` acceptable? Recommended: yes; it asserts a charm in a slot its belt does not have. Without design item 6 and that change, the owner's loot verdicts for charms show the phantom +35.86 EHP.
2. What should the owner claim on the deadeye sheet? Recommended: life flask off (it changes no number), charm off unless it really runs 75% of fights (it fires on cold hits for 4 s), mana flask on only if the owner drinks it through most fights, since that claim clears P5 INSUFFICIENT_MANA_SUSTAIN (see spec 14).
3. Should a PoB2 code import also switch unclaimed flasks and charms off? Recommended: no; the import mirrors the player's PoB2 file, and Pass 2 plus the dialog already handle it.
4. Should the dialog accept burst claims under the threshold? Recommended: not until the overview shows the audit's headline numbers when Pass 2 splits burst claims (`src/ui/api_overview.rs:164-196`).
