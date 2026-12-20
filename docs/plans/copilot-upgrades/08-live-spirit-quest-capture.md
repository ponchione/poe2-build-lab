# 08 Live Spirit quest capture

- Status: proposed, not started. Line references are at `5c5ed08`. Measurements used `target/release/poe2lab` built at 06:15 ET on 2026-12-20; `be0ff94` and `5c5ed08` landed after it but change neither eval, audit nor quest code.
- Depends on: nothing.
- Files touched: `src/copilot/client_log_parse.rs`, `src/copilot/client_log.rs`, `src/copilot/quest_tracker.rs`, `src/ui/companion_runtime.rs`, `src/ui/companion_progress.rs`, `src/ui/companion_quests.rs`, `src/ui/live_spirit_gap.rs` (new), `src/ui/mod.rs`, `src/ui/api_types.rs`, `src/ui/api_overview.rs`, `web/panels/live_spirit_gap.js` (new), `web/panels/companion_view.js`, `web/app.js`, `web/live_state.js`, `tests/ui_e2e_tests.rs`.
- Parallel with: 01 to 07 and 09. Specs 08 and 09 can be built in parallel. Both edit a few lines in `src/ui/companion_progress.rs` (`apply_owned_log_events`), `src/ui/api_types.rs` (`OverviewResponse`), `src/ui/api_overview.rs` (`assemble_overview_response`), `web/panels/companion_view.js` (`buildCompanionBannersHtml`), `web/app.js` and `web/live_state.js` (`formatLiveUpdatedToast`); whichever lands second rebases those hunks. Build 08 first if one agent does both: it is smaller.

## Goal

The live sheet counts the Spirit the character really has. When the player uses a Spirit quest reward in game, the companion records the claim from `Client.txt` and the live tree gets the reward node. When the live sheet still reserves more Spirit than it has, the workbench says what is missing and fixes it in one click. The fix is not to stop counting Spirit skills: the owner's Wind Dancer really is active in game; the sheet is missing the Gembloom Skull the player already used.

## Evidence

```bash
mkdir -p /tmp/p08 && cp builds/deadeye-dogfood/live.toml builds/deadeye-dogfood/spec.act1.toml /tmp/p08/
target/release/poe2lab eval /tmp/p08/live.toml --json > /tmp/p08/eval_live.json
target/release/poe2lab audit /tmp/p08/live.toml --json > /tmp/p08/audit_live.json
target/release/poe2lab check-tree /tmp/p08/live.toml --json
curl -s http://127.0.0.1:3737/api/characters/deadeye-dogfood/overview | jq '.eval.headline.spirit_unreserved, .quest_tracker.claimed_count'
F="/mnt/e/SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt"; rg -n 'Achivement|G1_12' "$F"
```

Variants are copies of `live.toml`: `live_skull` adds quest node 46213 to `[tree].nodes`; `live_wdoff` sets the Wind Dancer group `enabled = false`; `live_noflask` sets the three flask and charm items `active = false`.

| Sheet | FullDPS | TotalEHP | Spirit / unreserved | PoB2 warning | Audit errors |
|---|---|---|---|---|---|
| `live.toml` (Act 1, Lv 15, 18 points) | 172.07 | 531.47 | 0 / −30 | "Your unreserved Spirit is negative" | P2 UNCLAIMED_FLASK_OR_CHARM_TOGGLE x3, P3 STARTER_GEAR_RESOURCES_FAILED (codes NEGATIVE_SPIRIT, INSUFFICIENT_MANA_SUSTAIN), P5 NEGATIVE_SPIRIT, P5 INSUFFICIENT_MANA_SUSTAIN |
| `live_skull` (+46213) | 172.07 | 531.47 | 30 / 0 | none | P2 x3, P3 (INSUFFICIENT_MANA_SUSTAIN only), P5 INSUFFICIENT_MANA_SUSTAIN |
| `live_wdoff` | 172.07 | 531.47 | 0 / 0 | none | not run |
| `live_noflask` | 172.07 | 495.61 (cold res 33 to 8, cold max hit 585 to 426) | 0 / −30 | as `live.toml` | P3, P5 NEGATIVE_SPIRIT, P5 INSUFFICIENT_MANA_SUSTAIN |
| `live_skull_noflask` | 172.07 | 495.61 | 30 / 0 | none | P3 (INSUFFICIENT_MANA_SUSTAIN only), P5 INSUFFICIENT_MANA_SUSTAIN |
| `spec.act1.toml` (the plan) | 239.77 | 826.76 | 30 / 0 | none | P3 STARTER_GEAR_SURVIVABILITY_FAILED only; mana cost 12.76/s against regen 15.2/s |

`check-tree` on `live.toml`: legal, 18 of 18 points (14 level points plus 4 quest points). With 46213 it stays legal; 46213 is a free quest node (`free_nodes_allocated` 1). The overview GET on the running UI reports the same `spirit_unreserved` −30, the same audit errors, and `quest_tracker.claimed_count` 0 of 25.

### Root cause of the −30

- `live.toml` group 1 (`label = "Wind Dancer"`, `role = "spirit_buff"`, `enabled = true`, gem `Metadata/Items/Gem/SkillGemWindDancer` level 4) reserves 30 Spirit; `data/poe2.db` gives Wind Dancer `spiritReservationFlat` 30 at every gem level.
- The owner added it: `.git/poe2-verify/logs/app.jsonl` shows POST `/live/init` at 00:36:07Z, 13 "equipped clipboard item into live.toml" entries, then four POST `/live/skills` at 01:29 to 01:30Z. `build_group` (`src/character/live_skills.rs:157-174`) clones the planned group, so the live group matches the plan's Wind Dancer. The init mode is not in the log (unverified).
- Ranger Spirit at Act 1 comes only from quest node 46213, `QuestFlagRewardPassiveSpiritDraught1Used`, "+30 to Spirit", info "King in the Mists (Gembloom Skull)", area Freythorn `G1_12` (`data/poe2.db` entity `quest_reward`; node listed in `src/buildspec/milestones.rs:16-36`). The live tree does not have it, and `builds/deadeye-dogfood/character.toml` has no `quest_flags`.
- The player did use the skull. The real log has, after entering Freythorn at 19:04:53 (line 7814) and 19:06:10 (line 7847):

```
2026/12/19 19:27:54 124838812 d0ae25a7 [INFO Client 20628] Achivement stored: FRGemSkull1
2026/12/19 19:27:54 124838812 d0ae25a7 [INFO Client 20628] Achivement stored: FRGemSkull1
2026/12/19 19:27:55 124838921 d7c73871 [INFO Client 20628] Steam stats stored
```

- These are the only two `Achivement` lines in the 8626-line log (12 Dec to 19 Dec, three characters). The game spells it "Achivement". Mapping `FRGemSkull1` to the Act 1 Spirit quest is an inference from the name, the zone and the time; it is the only achievement in the log.
- Nothing records it. Today the line parses as `ClientLogEvent::NpcDialogue { speaker: "Achivement stored", text: "FRGemSkull1" }` through the fallback at `src/copilot/client_log_parse.rs:117-119` and `parse_npc_dialogue` (`:181-205`). Quest flags change only through POST `/api/characters/{slug}/quests` (`src/ui/companion_quests.rs:47-122`).
- So the root cause is a missed capture, not a counting rule. Gating Spirit skills by available Spirit would switch off a skill the player runs and hide the missing 30 Spirit; the sheet would then still be wrong as soon as the player adds a second Spirit skill.

### Why P2, P3 and P5 fail

- P5 NEGATIVE_SPIRIT (`src/guardrails/pass5_resources.rs:279-286`): same root cause; gone with 46213. The check is correct: PoB2 treats negative unreserved Spirit as invalid (`vendor/PathOfBuilding-PoE2/src/Modules/BuildDisplayStats.lua:155`), and in game a reservation that does not fit cannot be active (game behaviour, not checkable in vendor data).
- P3 STARTER_GEAR_RESOURCES_FAILED (`src/guardrails/pass3_starter_gear.rs:724`) repeats the Pass 5 codes on starter gear; it loses NEGATIVE_SPIRIT with 46213 and keeps the mana code.
- P2 UNCLAIMED_FLASK_OR_CHARM_TOGGLE x3 (`src/guardrails/pass2_config.rs:285-320`): a separate cause. Live equip marks every flask, and charms up to the charm limit, `active = true` with no `uptime_claims` (`src/character/live_gear.rs:201-215`). The alarm is right about the sheet, which counts the Thawing Charm and both flasks as always on (TotalEHP 531.47 against 495.6 with them off). Not a Spirit issue; see Open questions.
- P5 INSUFFICIENT_MANA_SUSTAIN (`pass5_resources.rs:337-348`): 15.1/s cost against 5.7/s from regen, leech and on-hit. Pass 5 does not count the "Gain N Mana per enemy killed" on the owner's bow and gloves, and the mana flask has no claim. Partly a model gap, separate from Spirit; see Open questions.

## Current behavior

- `parse_client_log_line` (`src/copilot/client_log_parse.rs:52-156`) recognizes zone, scene, loading, passive allocation (`:93-103`), connection, chat and NPC lines. `ClientLogEvent` (`src/copilot/client_log.rs:20-72`) has no achievement variant.
- `read_recent_state` keeps level-ups, zones, allocations, other players, connections and log openings for catch-up (`src/copilot/client_log.rs:136-147`). `ClientLogSession::observe` (`:359-383`) holds zone and allocation events until the first own level-up and attributes them afterwards (`:375-380`).
- `handle_client_log_event` (`src/ui/companion_runtime.rs:353-449`) calls `apply_owned_log_events` (`src/ui/companion_progress.rs:226-279`) for attributed events. That function advances the live act and applies passive allocations; startup catch-up calls it too (`:314-376`).
- `update_character_quest_sync` (`src/ui/companion_quests.rs:47-122`) sets `profile.quest_flags`, saves the profile, and syncs `live.toml` with `QuestRewardCatalog::sync_live_spec_quest_reward` (`src/copilot/quest_tracker.rs:342-371`). The overview also applies flags to the live spec at evaluation time (`src/ui/api_milestone.rs:113-118` calling `apply_character_quest_overrides`, `quest_tracker.rs:298-339`).
- The quest zone alert (`src/ui/companion_quests.rs:168-208`, HUD toast `build_quest_zone_hud_toast` in `src/ui/companion_hud_events.rs:69-94`) reminds the player of unclaimed rewards but never records a claim.
- `compute_overview_sync` (`src/ui/api_overview.rs:69-254`) evaluates `live.toml` at the live act; `core.spec` and `core.eval` are the live sheet. The Stats tab shows "Spirit Free" from `eval.headline.spirit_unreserved` (`web/panels/stats.js:427`) with no explanation.

## Design

### Decisions

1. Fix capture, not the guardrail. Pass 5 already judges the live sheet by what the player can enable: reservations must fit in Spirit. A live sheet with negative unreserved Spirit is a sheet missing a fact, so the fix supplies the fact.
2. Record a quest claim from the `Achivement stored: <id>` line, with a map that holds only ids seen in a real log. Today that is one id.
3. A logged claim never overrides a value the player set: it applies only when `profile.quest_flags` has no entry for the quest.
4. When the live sheet still shows negative Spirit (an unmapped claim, Spirit from gear, or a skill the player turned off), the workbench shows a banner naming each unclaimed Spirit quest up to the live act and each enabled Spirit group, each fixed with one click through routes that exist today.
5. Never disable or skip a skill automatically.

### Client.txt event

Add to `ClientLogEvent` (`src/copilot/client_log.rs:23`):

```rust
/// A Steam achievement was stored (`Achivement stored: <id>`, the game's spelling). The line
/// names no character; see [`ClientLogSession`].
AchievementStored { timestamp: String, achievement_id: String },
```

- Serialized `{"kind":"achievement_stored","timestamp":"2026/12/19 19:27:54","achievement_id":"FRGemSkull1"}`.
- Parse in `parse_client_log_line` right after the passive allocation branch (`client_log_parse.rs:103`), before the chat and NPC fallback: `rest.strip_prefix("Achivement stored: ")`, trim, accept only a non-empty id of ASCII letters, digits and `_`.
- Add the variant to the `read_recent_state` filter (`client_log.rs:137-145`) and to the held-and-attributed arm of `ClientLogSession::observe` (`client_log.rs:375`).
- In `handle_client_log_event` merge it into the empty `Connected` arm (`companion_runtime.rs:447`) as `ClientLogEvent::Connected { .. } | ClientLogEvent::AchievementStored { .. } => {}`. That file is at 449 of 450 lines; do not add lines there.

### Achievement map (`src/copilot/quest_tracker.rs`)

```rust
/// Steam achievement ids that `Client.txt` logs when a campaign quest reward passive is used,
/// paired with the quest flag they prove. Only ids observed in a real log belong here.
const ACHIEVEMENT_QUEST_REWARDS: &[(&str, &str)] =
    &[("FRGemSkull1", "QuestFlagRewardPassiveSpiritDraught1Used")];

impl QuestRewardCatalog {
    pub fn quest_for_achievement(&self, achievement_id: &str) -> Option<&QuestRewardEntry>;
}
```

It matches the id exactly and returns `self.get(quest_id)`. An unknown id returns `None`; the caller logs it at `debug!` with target `poe2lab::companion` so new ids can be added when they appear.

### Recording the claim (`src/ui/companion_quests.rs`, `src/ui/companion_progress.rs`)

- In `apply_owned_log_events` (`companion_progress.rs:236-271`) collect `AchievementStored` ids into a `Vec<String>`; after the allocations call `record_logged_quest_rewards(state, &profile.slug, &achievements)` when it is non-empty.
- Extract the write block of `update_character_quest_sync` (`companion_quests.rs:90-108`) into `fn persist_quest_reward(state: &AppState, slug: &str, profile: &mut CharacterProfile, live_path: &Path, quest_id: &str, claimed: bool, option: Option<&str>) -> Result<bool, ApiError>`. It takes `state.lock_live_writes()` and `state.builds_gate.begin_internal_write()`, saves the profile, then loads, syncs and atomically writes `live.toml`. Both the POST route and the new function use it, so there is one write path.
- New `pub(crate) fn record_logged_quest_rewards(state: &AppState, slug: &str, achievement_ids: &[String])`: resolve the live spec with `resolve_live_spec`; map ids through `quest_for_achievement`, dedupe; skip choice quests (`is_choice()`) and quests whose flag is already present (true or false); set the flag to true and call `persist_quest_reward` for each. Then `state.invalidate_character_caches(slug)`, `refresh_active_quest_zone_after_update` (`:124`), broadcast SSE `live_updated` with `{"slug","kind":"quest","quest_id","label": entry.info,"stat": entry.stat}`, and dispatch a HUD toast: `HudToastKind::ZoneQuest`, `HudTone::Good`, title "Quest reward recorded", subtitle `entry.info`, metrics `[entry.stat]`, `DEFAULT_HUD_DURATION_MS`. Errors go to `warn!` and `state.companion.set_last_error`, as `apply_logged_allocations` does.

### Spirit gap in the overview

Types in `src/ui/api_types.rs`; `OverviewResponse` (`:191-205`) gains `#[serde(skip_serializing_if = "Option::is_none")] pub live_spirit_gap: Option<LiveSpiritGap>`:

```rust
#[derive(Debug, Clone, Serialize)]
pub struct LiveSpiritGap {
    pub spirit: f64,
    pub reserved: f64,
    pub missing: f64,
    pub quests: Vec<SpiritQuestCandidate>,
    pub groups: Vec<SpiritGroupCandidate>,
}
#[derive(Debug, Clone, Serialize)]
pub struct SpiritQuestCandidate { pub quest_id: String, pub info: String, pub area: String, pub act: u8, pub spirit: u32 }
#[derive(Debug, Clone, Serialize)]
pub struct SpiritGroupCandidate { pub group_index: usize, pub label: String, pub spirit_cost: u32 }
```

New `src/ui/live_spirit_gap.rs` with `pub(super) fn live_spirit_gap(res: &LoadedGameResources, profile: &CharacterProfile, spec: &BuildSpec, eval: &OverviewEvalBlock, quests: &QuestTrackerView) -> Option<LiveSpiritGap>`, called from `assemble_overview_response` (`src/ui/api_overview.rs:36-64`) so it sees fresh quest flags on cached cores:

- `None` when `eval.headline.spirit_unreserved >= -1e-6` (the Pass 5 epsilon).
- `spirit` from `eval.raw_outputs["Spirit"]` via `OutputScalar::as_f64`; `missing = -spirit_unreserved`; `reserved = spirit + missing`.
- `quests`: entries of `quests.entries` with `!claimed`, `!entry.is_choice()`, `entry.act <=` the act of `res.milestones.get(&profile.current_milestone)`, and `entry.stat` of the exact form `+N to Spirit` (`N` parsed as `u32`). Keep catalog order (act, then index).
- `groups`: enabled groups of `spec.skills` with an enabled gem whose `lookup_gem_in_db` record (`src/copilot/gem_db.rs:83`, db from `res.db_pool.checkout()`) has `is_spirit` and `spirit_cost > 0`; `label` is the group label or the gem name. If the checkout fails, `groups` is empty and a `warn!` is logged.

For the owner today: `{"spirit":0,"reserved":30,"missing":30,"quests":[{"quest_id":"QuestFlagRewardPassiveSpiritDraught1Used","info":"King in the Mists (Gembloom Skull)","area":"Freythorn","act":1,"spirit":30}],"groups":[{"group_index":1,"label":"Wind Dancer","spirit_cost":30}]}`.

### Workbench banner

- Append `<div class="companion-banner hidden" data-spirit-gap-banner role="status" aria-live="polite"></div>` to `buildCompanionBannersHtml` (`web/panels/companion_view.js:8-10`).
- New `web/panels/live_spirit_gap.js` (vanilla ES module, no dependencies) modelled on `web/panels/companion_new_character.js`: `formatSpiritGapSummary(gap)` returns "Live sheet reserves 30 Spirit but has 0"; `renderSpiritGapBannerHtml(gap, { busy, offline })`; `mountSpiritGapBanner({ host, isOffline, onClaimQuest, onDisableGroup, onToast })` returns `{ render(gap) }`.
- Markup: badge "SPIRIT GAP", the summary in `<strong>`, then "In game a Spirit skill only runs when its reservation fits, so this sheet is missing a Spirit source or the skill is off. Spirit from an item: copy the item with Ctrl+C." Actions: one `<button type="button" class="btn btn-sm btn-gold" data-spirit-quest="{quest_id}">Used {info} (+{spirit})</button>` per quest and one `<button type="button" class="btn btn-sm" data-spirit-group="{group_index}">{label} is off in game</button>` per group. Escape every string with `escapeHtml`.
- States: hidden when `gap` is null; shown; busy (all buttons disabled, clicked label "Saving..."); offline (`api.isOffline`, the `--export-html` bundle) shows the text without buttons; on error a `bad` toast and the banner stays.
- Wire in `web/app.js` next to `wireCompanionWorkbench` (`:278`): `onClaimQuest: (quest_id) => liveActions.updateQuestReward({ quest_id, claimed: true })` and `onDisableGroup: (group_index) => liveActions.updateLiveSkills({ action: 'toggle_group', group_index, enabled: false })`, both existing (`web/live_state.js:290`, `:212`). Call `render(appState.overview?.live_spirit_gap || null)` in `syncAllPanels` (`web/app.js:305-329`).
- `formatLiveUpdatedToast` (`web/live_state.js:102-129`) gains `kind === 'quest'`: "Recorded {label} ({stat}) from Client.txt". The existing SSE handler (`web/panels/companion_bar.js:345-353`) already reloads the overview on `live_updated`, which hides the banner.

### Edge cases

- The line is printed twice: the second is a no-op because the flag is present.
- An achievement before the session's first own level-up is held by `ClientLogSession` and applied on `claim`, like allocations.
- Startup catch-up replays the line from the 4 MB tail: still a no-op once the flag exists. A player who unmarked the quest keeps `false`.
- An achievement while the session belongs to another character, or with no `live.toml`, records nothing.
- A second character on the same Steam account may never log the achievement again (unverified); the banner covers it.
- A quest whose act is above the live act is not offered; the overview override (`quest_tracker.rs:315-319`) would not allocate it yet.
- Spirit on gear is not listed as a candidate; the text points to Ctrl+C.
- Only the primary weapon set is checked, as the headline is; Pass 5 still checks every set.

## Out of scope

- Live flask and charm defaults (P2) and on-kill mana in Pass 5: separate causes, see Open questions.
- Achievement ids for the Act 3 skulls (Gemrot 14354, Gemcrust 55625) and Uhtred's Boon 7753: not observed yet.
- Any change to guardrail passes, Spirit skill gating, or automatic skill disabling.
- Capturing Spirit from gear beyond the existing Ctrl+C equip flow.

## Build steps

1. `src/copilot/client_log.rs`: add `AchievementStored`; extend the recent-state filter and `ClientLogSession::observe`.
2. `src/copilot/client_log_parse.rs`: parse the line before the chat and NPC fallback.
3. `src/copilot/quest_tracker.rs`: add `ACHIEVEMENT_QUEST_REWARDS` and `quest_for_achievement`.
4. `src/ui/companion_quests.rs`: extract `persist_quest_reward`; add `record_logged_quest_rewards`.
5. `src/ui/companion_progress.rs`: collect achievement ids in `apply_owned_log_events` and call step 4.
6. `src/ui/companion_runtime.rs`: merge the arm with `Connected` (no new lines).
7. `src/ui/api_types.rs`, `src/ui/live_spirit_gap.rs` (new), `src/ui/mod.rs`, `src/ui/api_overview.rs`: add the gap types, function and field.
8. `web/panels/live_spirit_gap.js` (new), `web/panels/companion_view.js`, `web/app.js`, `web/live_state.js`: banner, wiring, toast text. Read `.agents/skills/modern-web-guidance/SKILL.md` first.
9. `tests/ui_e2e_tests.rs`: add the test below; watch it fail on the unchanged code, then pass.

## Verification

### Behavioral test

`tests/ui_e2e_tests.rs`, new test `companion_records_spirit_quest_from_achievement_and_closes_live_spirit_gap`, built like `companion_adopts_fresh_character_and_offers_to_track_unknown_ones` (`:2204-2366`):

1. `create_temp_workspace`, `TestUiServer::start`; create an active Ranger profile at level 15, milestone `act1`, no in-game name.
2. POST `/api/characters/{slug}/live/init` `{"mode":"fresh","milestone":"act1"}`, then POST `/live/skills` `{"action":"add_group","gem_id":"Metadata/Items/Gem/SkillGemWindDancer"}` (unverified that `resolve_gem` in `src/character/live_skills.rs` takes the metadata id; use `"Wind Dancer"` if it does not). A bare Ranger start tree with Wind Dancer measured 0 / −30 Spirit, and 30 / 0 with 46213.
3. GET `/overview`: assert `eval.headline.spirit_unreserved == -30` and `live_spirit_gap.quests[0].quest_id == "QuestFlagRewardPassiveSpiritDraught1Used"` with `spirit == 30`, and one group with `spirit_cost == 30`.
4. `handle_client_log_event` with `LevelUp { character_name: "Ptoelma", class_name: "Ranger", level: 15 }`, then `AchievementStored { achievement_id: "FRGemSkull1" }` twice.
5. Assert `load_character(..).quest_flags["QuestFlagRewardPassiveSpiritDraught1Used"] == true`; `live.toml` `tree.nodes` contains 46213; the Wind Dancer group is still `enabled`; GET `/overview` gives `spirit_unreserved == 0` and no `live_spirit_gap`.
6. POST `/quests` `{"quest_id":"QuestFlagRewardPassiveSpiritDraught1Used","claimed":false}`, feed the achievement again, assert the flag stays `false`.

It catches: gating the Spirit skill instead of capturing the claim (step 5 enabled check); setting only the profile flag, which the overview override hides (step 5 `live.toml` check); leaving the line parsed as NPC dialogue (step 5); a gap that ignores quest flags or the live act (step 3 and 5); a logged claim overriding the player (step 6).

### End-to-end check

On a scratch workspace, never on `builds/`:

```bash
R=/tmp/e2e08; mkdir -p $R/builds && cd $R
for p in vendor lua web data profiles overlays .runtime vendor.lock Cargo.toml; do ln -s /home/mitch/source/poe2-build-lab/$p $p; done
cp -r /home/mitch/source/poe2-build-lab/builds/deadeye-dogfood /home/mitch/source/poe2-build-lab/builds/.active builds/
cp "/mnt/e/SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt" $R/Client.txt
/home/mitch/source/poe2-build-lab/target/debug/poe2lab --root $R ui --port 3838 --companion --client-txt $R/Client.txt &
curl -s http://127.0.0.1:3838/api/characters/deadeye-dogfood/overview | jq '{spu: .eval.headline.spirit_unreserved, gap: .live_spirit_gap, flags: .character.quest_flags, errs: [.audit.findings[] | select(.severity=="error") | "\(.pass) \(.code)"]}'
grep -c 46213 $R/builds/deadeye-dogfood/live.toml
```

Expected after the change: catch-up reads the 19:27:54 line, `flags` has the Spirit quest `true`, `spu` 0, no `gap`, `grep` prints 1, FullDPS 172.07, TotalEHP 531.47, and errors are P2 UNCLAIMED_FLASK_OR_CHARM_TOGGLE x3, P3 STARTER_GEAR_RESOURCES_FAILED (codes INSUFFICIENT_MANA_SUSTAIN only), P5 INSUFFICIENT_MANA_SUSTAIN. As a control, the same run on `5c5ed08` reports `spu` −30 and the P5 NEGATIVE_SPIRIT error. To see the banner, copy a fresh scratch `live.toml` without 46213, remove the `Achivement` lines from the scratch `Client.txt`, restart, open http://127.0.0.1:3838 and take a screenshot of the banner, click "Used King in the Mists (Gembloom Skull) (+30)", and screenshot the hidden state with "Spirit Free 0". Unverified: whether the UI starts on a root without `.git`; if not, `mkdir -p $R/.git/poe2-verify/logs`. `--companion` also starts the clipboard watcher and HUD; stop the scratch server when done.

### Gates

`make check`, `make check-full`, `make promises`, `make ui-smoke`, `make strip-comments`, and the two banner screenshots.

## Done when

- [ ] `Achivement stored: FRGemSkull1` becomes `AchievementStored` and sets the Spirit quest flag and node 46213 on the owning character's live sheet.
- [ ] A flag the player set is never changed by the log.
- [ ] The overview reports `live_spirit_gap` only while unreserved Spirit is negative, with the owner's numbers above.
- [ ] The banner fixes the gap with one click and shows text only in the offline bundle.
- [ ] The behavioral test passes and failed before the change; gates pass; this spec file is deleted in the same commit.

## Open questions

1. Should live equip stop marking flasks and charms always active? Recommended: yes, in a follow-up spec. Write them `active = false` in `apply_live_equip_mutation` (`src/character/live_gear.rs:201-215`) and let the player turn one on with an uptime claim. It clears P2 x3 and moves the owner's TotalEHP from 531.47 to the honest 495.6.
2. Should Pass 5 count "Gain N Mana per enemy killed"? Recommended: yes, only with an explicit kill-rate uptime claim, in a follow-up; until then the live mana failure stands and the owner can claim the mana flask.
3. Which ids do the Act 3 skulls log? Recommended: add them to `ACHIEVEMENT_QUEST_REWARDS` only after they appear in the owner's `Client.txt`; the `debug!` log of unknown ids shows them.
4. Is it true that the game refuses to activate a Spirit skill whose reservation does not fit? Recommended: the owner confirms once in game; the banner text relies on it, and PoB2 already treats the state as invalid.
