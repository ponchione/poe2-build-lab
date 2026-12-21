# 25 Flask and charm claims are never silently ignored

- Status: proposed, not started. Source references are at `1952c60`; measurements used `target/release/poe2lab` built from `1952c60` on 2026-12-20.
- Depends on: nothing.
- Files touched: `src/guardrails/pass3_starter_gear.rs`, `src/guardrails/pass2_config.rs`, `tests/guardrails_tests.rs`, this spec, `README.md` in this folder.
- Parallel with: 06 is the only other open spec; land this first.

## Goal

An uptime claim on a flask or charm either counts or produces a finding that says why it doesn't. Two cases fail that today:

- **Pass 3 drops claims on Magic and Rare flasks and charms.** The owner's live Flask 2 is Magic. After the owner claims it as spec 10 asks, Pass 5 credits it but Pass 3 still fails mana. A Normal-rarity flask with the same base gets full credit.
- **Pass 2 accepts a claim on a switched-off flask or charm.** Pass 2 marks the claim valid and `included_in_headline: true`, but PoB2 never applies the item, so Pass 5 credits 0.0/s with no finding. A plan written by hand or by an LLM hits this whenever it adds a claim without `active = true`.

## Evidence

All runs used `target/release/poe2lab --json audit <copy> --milestone act1` on copies; nothing under `builds/` was written.

**Pass 3 and rarity.** Copy of `builds/deadeye-dogfood/live.toml`, with Flask 2 (`live_flask_2`, "Greater Mana Flask of the Constant", Magic) claimed in the shape `POST /live/uptime` writes: `var = "Flask 2"`, `source = { kind = "flask", id = "live_flask_2" }`, uptime 0.8.

| Flask 2 on the copy | Pass 5 claimed mana | Pass 3 claimed mana | Pass 3 result |
|---|---|---|---|
| Magic (as in game) | 38.6/s, passes | 0.0/s | `STARTER_GEAR_RESOURCES_FAILED` (`INSUFFICIENT_MANA_SUSTAIN`: cost 16.9/s, recovery 5.0/s) |
| the same base made Normal (rarity line changed, suffix removed) | 38.6/s, passes | 28.8/s (0.8 × 36) | passes |

Only the rarity changed between the rows. The starter build puts a Greater Mana Flask in Flask 2 in both cases, under the same item key.

**Pass 2 and switched-off flasks.** Copy of a seed-0 `optimize --out` of the deadeye plan. Its `Flask 2` item (`key = "flask-mana"`, Normal Ultimate Mana Flask) has no `active` line, so it is off (`ItemSpec.active` defaults to false, `src/buildspec/schema.rs:445-447`). Adding the same claim shape:

| Copy | Pass 2 claim | Pass 5 claimed mana | act1 result |
|---|---|---|---|
| claim, flask off | `source_verified: true`, `included_in_headline: true`, no finding | 0.0/s | fails `INSUFFICIENT_MANA_SUSTAIN` (11.3/s against 5.1/s) |
| claim, `active = true` | same | 35.2/s | passes every pass |

## Current behavior

- **Starter flasks** (`src/guardrails/pass3_starter_gear.rs:242-275`): `generate_starter_build` replaces each flask with a Normal base for the act's item level (`Rarity: NORMAL\n{base}\nQuality: …`). It calls `push_normalized_special_item`; charms do the same at `:279-311`.
- **`push_normalized_special_item`** (`:507-537`) clones the item, so the key stays the same, and swaps in the new raw text. When the original rarity is not `NORMAL` (`:523`), it sets `active = false` and leaves the item out of `kept_verbatim_items`. A Normal item stays active and is pushed to `kept_verbatim_items`.
- **Claim retention** (`:416-446`) keeps a claim on an item, flask, charm, unique or jewel only when its source matches a kept build enabler, an enabler jewel slot or a `kept_verbatim_items` entry. Dropped claims also lose their config var (`:447-…`). A Magic or Rare flask's claim is therefore dropped. Pass 5's probe (spec 21, `src/guardrails/pass5_sustain.rs` `claimed_flask_slots`) needs an active flask and a claim, so it credits nothing.
- **`verify_claim_source`** (`src/guardrails/pass2_config.rs:378-413`) accepts a claim whose kind is item, unique, flask, charm or jewel when any item is equipped or socketed (`is_item_equipped_or_socketed`, `src/guardrails/types.rs:322-325`) and matches the source. It never checks `active`, although its error text says "not present/enabled in the build" (`pass2_config.rs:191-200`).
- **Existing test:** `h16_normalizes_non_enabler_unique_charms_and_strips_dropped_claim_config_vars` (`tests/starter_gear_tests.rs:777`) asserts that claims citing Unique flasks and charms are dropped and the normalized Unique flask is off. That stays correct: a unique's defining effect is gone in the starter build.

## Design

**Pass 3: keep Magic and Rare claims.**
- In `push_normalized_special_item`, treat flasks and charms whose original rarity is `MAGIC` or `RARE` like Normal ones: keep `active` as the headline item has it, and push the original item to `kept_verbatim_items`. Claim retention then keeps their claims, and Pass 5's probe measures the normalized base. No mods carry over, so only the base's recovery or effect counts, which is what a starter character has.
- `UNIQUE` items keep today's behavior, and the h16 test must pass unchanged.
- The function's `kind` argument already says "flask" or "charm"; key the rule on it, not on the slot name.
- `special_slot` items (arms, legs, Prospero's coin) are out of scope and keep today's behavior.

**Pass 2: reject claims on switched-off flasks and charms.**
- In `verify_claim_source`, when the matched item sits in a flask or charm slot, also require `item.active`. Use `is_flask_or_charm_slot` (`src/guardrails/types.rs:270`), which `pass2_config.rs` already imports.
- The claim then fails with the existing `INVALID_CLAIM_SOURCE` error. Extend its message for this case, for example "uptime_claim 'Flask 2' cites flask:flask-mana, which is switched off; set active = true or remove the claim". Do not add a new finding code.

`src/guardrails/pass3_starter_gear.rs` sits at its 877-line ratchet ceiling (`docs/architecture/ratchets.yaml:18`), so this change must not add net lines there.

## Out of scope

- Unique flasks and charms.
- Charm effects beyond what the normalized base already carries.
- How the UI sets claims; spec 10's route already writes `active` and the claim together.

## Build steps

1. Change `push_normalized_special_item` as in Design, staying within the ratchet.
2. Change `verify_claim_source` and its message.
3. Add the test below, watch it fail on `1952c60`, then pass. The h16 test and spec 21's test must pass unchanged.
4. Run `make promises`. No committed fixture has a flask or charm claim today, so no scenario should change. If one does, explain why in the commit message.
5. Delete this spec and move it to "Landed" in the README, in the same commit.

## Verification

- **Test:** add `flask_claims_count_on_magic_flasks_and_fail_on_switched_off_flasks` to `tests/guardrails_tests.rs`, next to spec 21's `pass5_claimed_sustain_counts_only_measured_flask_recovery` (`:1397`). Reuse that test's `base_spec` setup: the Leap Slam warrior whose mana gap an Ultimate Mana Flask claim covers. Run `run_audit_in_test` with `AuditOptions { skip_starter_gear: false, ..AuditOptions::default() }`, not `fast_opts()` (`:915`), which skips Pass 3:
  1. Make the Flask 2 raw Magic, for example `Item Class: Mana Flasks\nRarity: MAGIC\nUltimate Mana Flask of the Constant\nQuality: 0\n` plus one suffix line taken from `data/poe2.db`. Keep it active and claim it at `headline_min_uptime`. Assert no `INSUFFICIENT_MANA_SUSTAIN` in Pass 5 and no `STARTER_GEAR_RESOURCES_FAILED` in Pass 3, and that the Pass 3 resources report a claimed mana rate above zero.
  2. Set the same flask `active = false` and keep the claim. Assert an `INVALID_CLAIM_SOURCE` finding whose message says the flask is switched off.

  The h16 test (`tests/starter_gear_tests.rs:777`) keeps covering Unique claims, unchanged. The new test catches two plausible wrong fixes: keeping the claim while leaving the normalized flask off (Pass 3 still credits 0), and fixing Pass 3 without the Pass 2 check.
- **End to end:**
  - The Magic-flask live copy from Evidence passes Pass 3 with about 28.8/s claimed.
  - The switched-off plan copy reports `INVALID_CLAIM_SOURCE` for its Flask 2 claim.
  - The switched-on plan copy still passes act1.
- **Gates:** `make check`, `make check-full`, `make promises`.

## Done when

- [ ] A claim on a Magic or Rare flask or charm survives Pass 3 and is measured on the normalized base.
- [ ] Unique claims are still dropped, and the h16 test passes unchanged.
- [ ] A claim on a switched-off flask or charm produces `INVALID_CLAIM_SOURCE` with a message that says so.
- [ ] The new test fails on `1952c60` and passes with the change.
- [ ] `pass3_starter_gear.rs` stays at or below 877 lines.
- [ ] This spec is deleted and the README lists it under "Landed".

## Open questions

- Should a claim on a switched-off flask switch it on instead of failing? Recommended: no. The flask's `active` flag and its claim are one statement in spec 10's model, and a loud finding teaches an LLM driving the tool to write both. Silently switching items on would hide typos in the claim's source.
