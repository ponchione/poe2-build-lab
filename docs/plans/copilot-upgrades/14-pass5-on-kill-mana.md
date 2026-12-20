# 14 Pass 5 on-kill mana

- Status: recommendation: do not build; waiting for the owner's decision. Line references are at `60d5498`, whose code is identical to `5c5ed08`. Measurements used `target/release/poe2lab` built at 06:15 ET on 2026-12-20 (after `c75038b`); later commits do not touch eval, audit or Pass 5. Each call took about 1 s on a busy machine; timings are not meaningful.
- Depends on: nothing.
- Files touched: none. Open question 2 names the one file a small follow-up would touch.
- Parallel with: everything; there is nothing to build.

## Goal

Recommendation: do not build. Counting "Gain N Mana per enemy killed" in Pass 5 behind a kill-rate claim would not change the owner's verdict at any kill rate a boss fight allows, PoB2 has no kill rate to check a claim against, and the copilot cannot observe kills. The live P5 INSUFFICIENT_MANA_SUSTAIN failure is real: firing Poisonburst Arrow without pause empties the 142 mana pool in 15 s. Separately, Pass 5 already counts the bow's on-kill line as full mana sustain whenever any valid claim cites the bow; Open question 2 proposes closing that.

## Evidence

```bash
mkdir -p /tmp/spec14 && cp builds/deadeye-dogfood/live.toml /tmp/spec14/
B=target/release/poe2lab
$B eval /tmp/spec14/live.toml --json | jq '.outputs | {ManaCost, Speed, ManaPerSecondCost, ManaRegenRecovery, ManaLeechRateTotal, ManaOnHitRate, ManaOnKill, Mana}'
$B audit /tmp/spec14/live.toml --json | jq '.pass5_resources.weapon_sets[0], .pass3_starter_gear.resources.weapon_sets[0]'
rg -n -i 'mana per enemy killed|ManaOnKill|KilledRecently' vendor/PathOfBuilding-PoE2/src/Modules/ModParser.lua vendor/PathOfBuilding-PoE2/src/Modules/CalcOffence.lua vendor/PathOfBuilding-PoE2/src/Modules/ConfigOptions.lua
rg -n -i 'killrate|kills ?per ?sec|perkill' vendor/PathOfBuilding-PoE2/src/Modules/
rg -i 'slain|killed|kills' "/mnt/e/SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt"
```

Variants are copies of `live.toml` with the charm and both flasks off, as spec 10 makes them. `nogloves` deletes the gloves' "Gain 2(2-3) Mana per enemy killed" line. `killed8` adds `[config] multiplierKilledRecently = 8`. `bow_claim` adds `[[uptime_claims]] var = "conditionKilledRecently"`, `value = true`, `source = { kind = "item", id = "live_weapon_1" }`, `uptime = 0.8`. `manaflask_claim` turns `Flask 2` on with `var = "Flask 2"`, `source = { kind = "flask", id = "live_flask_2" }`, `uptime = 0.8`.

| Quantity | Value |
|---|---|
| Poisonburst Arrow cost and attack rate | 10 mana per attack (`ManaCost`) at 1.5125 attacks/s (`Speed`) |
| `ManaPerSecondCost` | 15.125/s |
| `ManaRegenRecovery`, leech, on-hit | 5.7/s, 0, 0 |
| Mana pool | 142 |
| `ManaOnKill` | 5 per kill: bow 3 and gloves 2 (`nogloves`: 3) |
| Gap | 9.425/s |
| Kill rate that closes the gap | 1.885 kills/s, which is 1.25 kills per arrow |
| Time to empty from full while attacking | 142 / 9.425 = 15.1 s |
| Recovery at a claimed 0.5 or 1 kill/s | 8.2/s or 10.7/s, still short of 15.125 |
| `killed8` | ManaOnKill 5, regen 5.7 and FullDPS 172.07 unchanged; adds P2 UNCLAIMED_CONFIG_TOGGLE |
| `bow_claim` | Pass 2 accepts it; P5 `mana_sustain_covered` true at 15.125 against 5.7 |
| `manaflask_claim` | P5 `mana_sustain_covered` true; P3 still fails INSUFFICIENT_MANA_SUSTAIN |
| P3 starter-gear build | 16.89/s against regen 5.0/s; its generated items carry no on-kill line |
| Plan `spec.act1.toml` (spec 08) | 12.76/s against regen 15.2/s: passes on regen alone |

### Findings

- Who grants it: two live items and no passive. The bow "Honour Wing" (Shortbow) has the suffix "of Absorption" (Tier 8), "Gain 3(2-3) Mana per enemy killed"; the gloves "Precise Torn Gloves of Absorption" have "Gain 2(2-3) Mana per enemy killed". `ManaOnKill` is 5 = 3 + 2 and drops to 3 without the gloves' line.
- How PoB2 models it: `ModParser.lua:594-596` maps "mana gained on kill", "mana per enemy killed" and "mana on kill" to `ManaOnKill`. `CalcOffence.lua:4888-4897` sums it per kill (zero for totems) and `:5088` combines it per skill. It stays an amount per kill: it is never multiplied by a rate or added to recovery, unlike on-hit (`ManaOnHitRate = ManaOnHit * hitRate`, `:4886`). The only kill inputs are "Have you Killed Recently?" and "# of Enemies Killed Recently" (`ConfigOptions.lua:1158-1164`), which feed conditional modifiers; `killed8` changed no mana output. No kill rate exists anywhere in `src/Modules`.
- The copilot cannot see kills: the only non-chat match in the owner's `Client.txt` is the player's own death ("Ptoelma has been slain."); the other matches are chat.
- So a kill-rate claim would be a player guess with nothing in PoB2 or the log to check it against.
- The failure is real. `ManaPerSecondCost` assumes the main skill is used without pause, which is the case Pass 5 guards: a boss or rare that does not die quickly. Kills there are close to zero, so on-kill mana adds nothing. In packs the owner would need 1.885 kills/s without a break to cover the gap.
- Honest fixes the tool already supports: claim the mana flask (spec 10 adds the one-click claim; `manaflask_claim` shows it clears P5), or follow the plan, which covers the cost with regen.
- The README follow-up "Pass 5 ignores Gain N Mana per enemy killed" is only half right: the line is left out of the rate sum, but any claim citing the item counts it as full sustain (`bow_claim`).

## Current behavior

- `run_pass5_resources_with_db` reads `ManaPerSecondCost`, `ManaRegenRecovery`, `ManaLeechRateTotal` and `ManaOnHitRate` (`src/guardrails/pass5_resources.rs:219-224`) and calls mana covered when cost is at most regen plus leech plus on-hit, or when `has_claimed_mana_sustain` is true (`:337-348`). `ManaOnKill` is not read.
- `spec_has_claimed_resource_sustain` (`src/guardrails/pass5_sustain.rs:26-44`) is true when any claim at or above `headline_min_uptime` has a source that describes sustain. For an item source it tests the item's raw text (`:84-90`) with `line_describes_resource_sustain` (`:141-168`), which accepts a line containing "mana" and "gain ", so "Gain 3 Mana per enemy killed" qualifies whatever the claim's `var` is. Pass 2 only checks that the cited item is equipped (`src/guardrails/pass2_config.rs:408-410`).
- A claim whose `var` is not a PoB2 config input fails earlier: PoB2 rejects it with `APPLIED_STATE_MISMATCH (state_id=1): config: unknown config key 'manaOnKill'` (measured). The loophole needs a real config var such as `conditionKilledRecently`.

## Design

None recommended. If the owner wants on-kill mana counted anyway, the least dishonest shape is:

- The player sets it, per sheet, in the workbench; the copilot never infers it, because neither PoB2 nor `Client.txt` provides kills.
- It rides on PoB2's own count: `[[uptime_claims]] var = "multiplierKilledRecently"`, `value = 8`, `source = { kind = "item", id = "live_weapon_1" }`, `uptime = 0.8`. Pass 5 would add `ManaOnKill * value / 4 * uptime` to recovery. "Recently" meaning 4 seconds is a game convention not found in `vendor/` (unverified).
- Costs: the same input turns on every "if you've killed recently" modifier in PoB2, so builds with those modifiers gain DPS from the same guess; and the owner would need `value` of at least 7.54 at full uptime to pass, a pack-clearing number that says nothing about bosses.

## Out of scope

- Life and Energy Shield on kill: the same reasoning applies.
- Flask charge gain from kills, which also funds the mana flask claim (PoB2 reports `ManaFlaskChargeGen` 0 here).

## Build steps

None.

## Verification

Nothing to build. To re-check the recommendation, rerun the Evidence commands on fresh copies; the numbers should match the table while `live.toml`, the PoB2 pin in `vendor.lock` and Pass 5 are unchanged.

## Done when

- [ ] The owner has decided. If the decision is not to build, delete this file and the matching README follow-up line; otherwise replace this file with a full spec.

## Open questions

1. Drop the kill-rate claim? Recommended: yes, for the reasons in Goal.
2. Close the on-kill loophole in Pass 5? Recommended: yes, as a small follow-up: add the kill phrases ("per enemy killed", "on kill", "when you kill") to the disqualifiers in `line_describes_resource_sustain` (`src/guardrails/pass5_sustain.rs:146-154`), which covers life too, with one negative test in `tests/guardrails_tests.rs`: a claim citing an equipped item whose only mana line is "Gain 3 Mana per enemy killed" must leave INSUFFICIENT_MANA_SUSTAIN. Nothing in the UI creates such claims today, so it is not urgent.
3. Should a claimed mana flask keep counting as full mana sustain whatever the gap (`manaflask_claim`)? Its refills also come from kills. Recommended: keep it for now; it is an explicit player claim and matches how Act 1 is played (drink during bosses). Revisit if a map-stage build relies on it.
