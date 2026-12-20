# 21 Pass 5 counts claimed sustain as a measured rate

- Status: proposed, not started. Source references are at `5effca4`; measurements used `target/release/poe2lab` built from `5effca4` on 2026-12-20.
- Depends on: nothing.
- Files touched: `src/guardrails/pass5_sustain.rs`, `src/guardrails/pass5_resources.rs`, `src/guardrails/mod.rs`, the other Pass 5 callers (`src/tree/weapon_set/eval.rs`, `src/guardrails/pass3_starter_gear.rs`), the optimizer and `what_if` call sites of `spec_has_claimed_*_sustain`, `tests/guardrails_tests.rs`, this spec, `README.md` in this folder.
- Parallel with: 22, 23, 24. Spec 23 also edits `src/guardrails/mod.rs`; rebase the second one onto the first.

## Goal

Pass 5 decides mana and life sustain from numbers, as ADR-0004 requires. Today any uptime claim at or above the profile's minimum uptime whose cited item, gem or passive has a line that mentions the resource marks sustain as covered, and the cost-versus-recovery comparison is skipped. After this change, a claim adds a recovery rate only when PoB2 can measure one: a claimed mana or life flask adds its PoB2 recovery rate times the claimed uptime. Every other claim adds nothing.

## Evidence

On a copy of the owner's live sheet (`builds/deadeye-dogfood/live.toml`, gitignored; copy it, never edit it), `target/release/poe2lab --json audit <copy> --milestone act1`:

| Uptime claims on the copy | Pass 5 |
|---|---|
| none | `INSUFFICIENT_MANA_SUSTAIN`: ManaPerSecondCost 15.1/s against ManaRegenRecovery+Leech+OnHit 5.7/s |
| `var = "conditionKilledRecently"`, uptime 0.9, source `item` `live_weapon_1` (the bow, "Gain 3 Mana per enemy killed") | clean |
| the same claim with source `passive` `46224` (Arcane Alchemy, "Mana Flasks gain 0.25 charges per Second") | clean |

Both clean results are false passes. Spec 14 (dropped) established that PoB2 never turns mana per kill into a rate, and that this sheet's mana shortfall is real: it would need about 1.9 kills per second without a break.

The live sheet's Flask 2 is "Greater Mana Flask of the Constant", which recovers 90 Mana over 2.50 seconds (36/s while active). Spec 10's audit found that claiming it at 0.8 uptime makes Pass 5 pass. The numbers support that one (0.8 × 36 = 28.8/s covers the 9.4/s gap), but Pass 5 never compares them: a claimed flask a tenth the size passes the same way.

## Current behavior

- `run_pass5_resources_with_db` (`src/guardrails/pass5_resources.rs:174`) computes `has_claimed_mana_sustain` and `has_claimed_life_sustain` once (`:184-187`). It treats mana as covered when `mana_per_second_cost <= 0`, when `ManaRegenRecovery + ManaLeechRateTotal + max(ManaOnHitRate, 0) >= cost`, or when `has_claimed_mana_sustain` is true (`:336-347`). Life works the same way (`:400-405`).
- `spec_has_claimed_resource_sustain` (`src/guardrails/pass5_sustain.rs:26-44`) is true when any claim passes `claim_provides_resource_sustain` (`:46-97`):
  - the claim's uptime is at least `headline_min_uptime`, and its `var` does not start with "multiplier";
  - for gem and passive sources, the DB entity's JSON has any string that `line_describes_resource_sustain` accepts (`:141-169`): it mentions "mana flask", or "mana" together with recover, regenerat, leech, recoup, restore or "gain ";
  - for an equipped item source, the same line test runs on the item's raw text (`:84-90`);
  - otherwise it falls back to a `var` naming pattern such as `manaregen` or `manaonkill` (`:92-96`).
- PoB2 counts a normal flask's recovery as ongoing only when the flask's effect "is not removed when full": `calcFlaskRecovery` returns nothing otherwise (`vendor/PathOfBuilding-PoE2/src/Modules/CalcPerform.lua:1811-1817`). When it does count, it adds `flaskTotal / flaskDur` to `ManaRecovery` or `LifeRecovery` (`:1826-1838`), and that sum feeds `ManaRegenRecovery` and `LifeRegenRecovery` (`vendor/PathOfBuilding-PoE2/src/Modules/CalcDefence.lua:1716-1719`). The flag can also come from a global mod: `ModParser.lua:5713-5718` maps "effect is not removed when unreserved mana is filled" to `ManaFlaskEffectNotRemoved`, and "life flask effects are not removed when unreserved life is filled" to `LifeFlaskEffectNotRemoved`.
- The audit evaluates each weapon set with `sup.eval_with_options` (`src/guardrails/mod.rs:349-356`) before it calls Pass 5 (`:400`). Tier A delta entries take `extra_mods` (`src/pob/delta.rs:103`), and the worker parses them into the config mod list (`lua/pob2_worker.lua`, `extra_mods` handling in `run_batch`).
- The optimizer and `what_if` read the same classifier as booleans: `spec_has_claimed_mana_sustain` and `spec_has_claimed_life_sustain` (`src/optimizer/greedy.rs:141-147`), used in `finalize.rs:176,344-345`, `what_if.rs:196-197`, `attr_prune.rs:286` and `attrs_delta.rs:69`.

## Design

- **Qualifying claims.** A claim qualifies for resource R only when its source resolves to an equipped item whose item class is R's flask ("Mana Flasks" or "Life Flasks"), and its uptime is at least `headline_min_uptime`. Spec 10's live uptime route writes exactly these claims (`src/character/live_uptime.rs:66`). Write one function, `claimed_flask_slots(spec, profile, resource) -> Vec<(slot, uptime)>`, that every caller uses.
- **Rate from PoB2.** For each weapon set Pass 5 checks, and only when a qualifying claim exists for a resource, run one Tier A delta probe on the loaded build. It has no node changes, `extra_mods` holds the matching flag line above, and its `weapon_set` is that set. The flask's full rate is the probe's `ManaRegenRecovery` (or `LifeRegenRecovery`) minus the base eval's. The claimed rate is that difference times the claim's uptime. When two claimed flasks share a resource, the probe measures both together; use the lower uptime for the sum, which never overstates. A flask the sheet has switched off adds nothing.
- **Pass 5 inputs.** Replace the two booleans with `claimed_mana_rate` and `claimed_life_rate` per weapon set, passed into `run_pass5_resources_with_db` (or a renamed successor) by the callers that hold the supervisor. Coverage becomes `regen + leech + on_hit + claimed_rate >= cost`. The finding message names the claimed rate, for example "… exceeding recovery 5.7/s plus claimed flask 0.0/s".
- **Optimizer and `what_if`.** They keep a boolean that skips the sustain barrier term, but it is now `!claimed_flask_slots(…).is_empty()`, so non-flask claims stop waiving it. The final audit decides pass or fail with the measured rate.
- **Delete the text heuristics** (ADR-0007): `claim_provides_resource_sustain`, `text_describes_resource_sustain`, `line_describes_resource_sustain`, the `var` naming fallback, and `json_any_str` and `lookup_entity_json_by_id_or_name` if nothing else uses them. `SustainResource` stays if the new code uses it.
- **Callers with no supervisor** must not guess. If a Pass 5 caller cannot run the probe, the claimed rate is 0 there, and the commit message lists those callers.

## Out of scope

- Mana per kill and other on-kill sustain (spec 14, dropped).
- Charm uptime and Pass 2's uptime rules.
- Flask charge economy: whether the player can sustain the claimed uptime is the player's claim, bounded by `headline_min_uptime`.

## Build steps

1. Confirm the probe works. On a copy of the live sheet with Flask 2 claimed through `POST /live/uptime` (or a hand-written claim of the same shape), run the probe and check that the difference is about 36/s. If the global flag line does not parse, find the exact wording PoB2 accepts in `ModParser.lua` before going on.
2. Add `claimed_flask_slots` and the probe in `src/guardrails/` next to Pass 5, and plumb the rates through the audit (`src/guardrails/mod.rs`), the weapon-set evaluator and Pass 3's starter-gear Pass 5 call.
3. Switch the optimizer and `what_if` booleans to the flask classifier.
4. Delete the heuristics.
5. Add the test below, watch it fail on `5effca4`, then pass. Run `make promises`. If a scenario's expectations change, show in the commit message that each change is a false pass this spec removes, and do not weaken `scripts/promises.sh`.
6. Delete this spec and move it to "Landed" in the README, in the same commit.

## Verification

- **Test:** add `pass5_claimed_sustain_counts_only_measured_flask_recovery` to `tests/guardrails_tests.rs`, near the existing `INSUFFICIENT_MANA_SUSTAIN` test (`:1392`). Use a fixture with a mana cost above its recovery and one equipped mana flask. Run the public audit entry point four times:
  1. no claims: `INSUFFICIENT_MANA_SUSTAIN`;
  2. a "Killed Recently" claim at 0.9 citing an equipped item with a "Gain N Mana per enemy killed" line: still `INSUFFICIENT_MANA_SUSTAIN`;
  3. a claim on the mana flask at an uptime whose rate covers the gap: no finding;
  4. the same claim at the profile minimum, on a flask whose rate times uptime falls short: `INSUFFICIENT_MANA_SUSTAIN`, with the claimed rate in the message.

  Case 2 catches keeping the text heuristic, and case 4 catches treating any flask claim as a pass.
- **End to end:** on copies of the live sheet, the "Killed Recently" bow claim and the Arcane Alchemy claim from Evidence both fail Pass 5. A Flask 2 claim at 0.8 passes, and its message shows about 28.8/s claimed.
- **Gates:** `make check`, `make check-full`, `make promises`.

## Done when

- [ ] Pass 5 has no boolean sustain bypass; claimed sustain is a PoB2-measured flask rate times uptime.
- [ ] Non-flask claims add nothing in Pass 5, the optimizer or `what_if`.
- [ ] The text and `var` heuristics are deleted.
- [ ] The test fails on `5effca4` and passes with the change.
- [ ] Both Evidence false passes now fail on copies of the live sheet.
- [ ] This spec is deleted and the README lists it under "Landed".

## Open questions

- Should a claimed flask count at most the uptime the profile allows for flasks, even if the player claims more? Recommended: no new cap. `headline_min_uptime` already sets the floor, and the claim is the player's statement about their own play.
