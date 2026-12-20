# 22 Starter gear stops treating ES Recharge Rate as maximum Energy Shield

- Status: proposed, not started. Source references are at `5effca4`; measurements used `target/release/poe2lab` built from `5effca4` on 2026-12-20.
- Depends on: nothing.
- Files touched: `profiles/starter_gear.toml`, `tests/starter_gear_tests.rs`, this spec, `README.md` in this folder.
- Parallel with: 21, 23, 24.

## Goal

The simulated starter gear used for every act audit spends its armour affixes on what the plan asks for. The mod group `EnergyShieldRegeneration` is the "% increased Energy Shield Recharge Rate" suffix, but `profiles/starter_gear.toml` lists it under the "maximum energy shield" priority. On the owner's deadeye plan, helmet, body armour, gloves and boots all spend their last affix on Recharge Rate instead of a resistance, so most of the act-4 audit failures come from the tool, not the plan.

## Evidence

`optimize` at seed 0 on a copy of `builds/deadeye-dogfood/spec.toml`, written to a scratch `out.toml`, then `target/release/poe2lab --json audit <scratch>/plan.toml --milestone act4` on a copy in a directory with no sibling `spec.act4.toml`. The plan's priorities are `["maximum life", "maximum energy shield", "elemental resistances", "chaos resistance", …]`.

| | Today | With `EnergyShieldRegeneration` removed from "maximum energy shield" |
|---|---|---|
| Helmet, body, gloves (3 affixes) | +89 Life; 23% increased Evasion and ES (with +22 Life); 17% increased ES Recharge Rate | +89 Life; the same hybrid; +23% to one resistance |
| Boots | 20% Movement Speed; +89 Life; 17% ES Recharge Rate | 20% Movement Speed; +89 Life; +23% Lightning Resistance |
| Act-4 survivability errors | Fire 22%, Cold 30%, Lightning 22% against the 50% floor; Fire and Lightning Max Hit 2749 against 2800 | Fire 45% against 50% only |
| Act 3 and act 5 | act3 fails only on attributes; act5 passes | unchanged |

The "with" column comes from a scratch workspace whose `profiles/starter_gear.toml` had that one line removed, run with `--root` pointed at it. `data/poe2.db` confirms the mod: `EnergyShieldRechargeRate4` is "(16-19)% increased Energy Shield Recharge Rate", group `EnergyShieldRegeneration`.

Fire at 45% is an honest gear limit, not part of this bug. Each element needs three single-resist rolls to reach 50%, and the act-4 template only gives the build seven such rolls across armour, rings and belt, so no assignment satisfies all three elements.

## Current behavior

- `[priority_mappings]` in `profiles/starter_gear.toml` maps each priority phrase to PoB2 mod groups. "maximum energy shield" (`:141-151`) ends with `"EnergyShieldRegeneration"` (`:150`). The "energy shield" list (`:152-161`) does not include it.
- `craft_deterministic_rare` (`src/guardrails/starter_craft.rs:89`) expands each priority in order (`expand_priority_groups`, `:241-256`), then fills the template's affix count from the first groups that can roll on the base (`:141-144`). Recharge Rate therefore takes the slot before "elemental resistances" gets one.

## Design

- Remove `"EnergyShieldRegeneration"` from "maximum energy shield".
- Add a phrase `"energy shield recharge" = ["EnergyShieldRegeneration"]` so a plan can still ask for the mod by name. `expand_priority_groups` matches the exact key first, so the existing "energy shield" phrase is unaffected.
- No code change. Do not change the resist rotation (`rotate_groups_for_slot`, `:278`); Evidence shows rebalancing cannot clear the remaining Fire gap.

## Out of scope

- Resist balancing across slots, affix counts and the act templates.
- Other priority mappings. If another phrase maps a group whose stat does not match the phrase, list it in the commit message.

## Build steps

1. Edit `profiles/starter_gear.toml`.
2. Add the test below and watch it fail on `5effca4`, then pass.
3. Run `make promises`. If a scenario's numbers change, check that every change is a starter armour piece trading Recharge Rate for a priority further down its list, and say so in the commit message.
4. Delete this spec and move it to "Landed" in the README, in the same commit.

## Verification

- **Test:** add `starter_armour_never_spends_max_es_priority_on_recharge_rate` to `tests/starter_gear_tests.rs`. Use `load_shadow_fixture()` with priorities `["maximum life", "maximum energy shield", "elemental resistances"]` and call `generate_starter_build` for the act4 milestone (`milestones.get("act4")`) and the balanced profile. Assert:
  - no generated `starter_rare` item's `mod_ids` contains an `EnergyShieldRechargeRate` mod;
  - helmet, body armour and gloves each roll at least one `FireResistance`, `ColdResistance` or `LightningResistance` mod.

  It catches two plausible wrong fixes: dropping the group from the wrong list, and also removing ES groups that are genuine maximum Energy Shield.
- **End to end:** repeat the Evidence commands on scratch copies. Act-4 errors drop to Fire 45% against 50% plus the attribute errors that spec 24 covers.
- **Gates:** `make check`, `make check-full`, `make promises`.

## Done when

- [ ] "maximum energy shield" no longer maps `EnergyShieldRegeneration`, and "energy shield recharge" does.
- [ ] The test fails on `5effca4` and passes with the change.
- [ ] The deadeye seed-0 act-4 audit loses the Cold and Lightning resist errors and both Max Hit errors.
- [ ] This spec is deleted and the README lists it under "Landed".

## Open questions

None.
