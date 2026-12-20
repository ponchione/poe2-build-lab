# Copilot upgrade specs

These specs turn poe2lab into a faster build-crafting copilot. They let an LLM question any passive pick in one call, make the optimizer's picks better and explain them, and keep the live character sheet honest. Each spec is self-contained: one builder agent can implement it from the spec, `AGENTS.md`, and the code.

## Specs and build order

A spec whose file is gone has landed; `git log --diff-filter=D -- docs/plans/copilot-upgrades/` shows the commit.

- [01 MCP `what_if` tool](01-mcp-what-if.md): test node adds and removes, or every branch of a tree, as deltas against the cached build in one call.
- [02 Headline output for `eval` and `audit`](02-slim-eval-audit-output.md): about 1 KB instead of 26 KB per call, so an LLM can iterate without drowning in JSON.
- 03 Optimizer pick provenance: record why each passive was picked, plus seed and revisions, where the UI, CLI and MCP can read it. Landed in `58e0fdc`.
- [04 Re-test attribute-only picks](04-optimizer-attribute-only-prune.md): after the attribute stage, drop notables that were only taken for attributes and refill the points.
- [05 Honest `optimize --out` description](05-optimize-out-honest-description.md): stop writing "all guardrails passing" into specs that fail.
- [06 Repair the deadeye plan](06-deadeye-plan-repair.md): a build task, not a tool change. Use the improved tools to produce a plan that passes every guardrail and keeps as much DPS as possible, then let the owner choose.
- [07 Live gear upgrade list](07-live-gear-upgrade-list.md): price each gear affix against the item you wear (upgrade a roll, fill a free slot, or swap out a named weaker affix) instead of stacking it on top, and list the best next change per slot.
- [08 Live Spirit quest capture](08-live-spirit-quest-capture.md): record Spirit quest rewards from the `Achivement stored` line in Client.txt, so the live sheet stops showing Spirit −30 for a skill the player really runs.
- [09 Live attribute and respec capture](09-live-attribute-and-respec-capture.md): record which attribute you picked and notice refunds, which Client.txt does not log.
- [10 Live flask and charm uptime](10-live-flask-charm-uptime.md): a flask or charm counts as active only when an uptime claim backs it, on the plan and the live sheet alike, and the player sets that claim on the gear slot. Clears the three false P2 errors on the live sheet.
- [11 Keep the attribute picks of required nodes](11-optimizer-keep-required-attribute-picks.md): the attribute stages stop changing the Str/Dex/Int pick on attribute nodes the player already allocated, so a re-optimized plan never asks for a respec.
- [12 Report guardrails at every staged act](12-staged-act-guardrails.md): `optimize` audits every act's tree and reports which acts fail and why. Report only, because a different node order would fix only 3 of the 15 measured act failures.
- [13 Headline output for the remaining tools](13-headline-output-remaining-tools.md): extend 02's headline mode to `supports`, `sensitivity`, `optimize`, `solve_tree`, `query` and `synergy`, which return 22 to 84 KB today.
- [14 Pass 5 on-kill mana](14-pass5-on-kill-mana.md): recommendation is not to build it. PoB2 has no kill-rate basis, Client.txt logs no kills, and the live sheet's mana failure is real. Build it only if the owner overrides.

Build in these lanes. Specs in one lane go in order; lanes are independent.

- 01, then 02, then 13. All three edit `src/mcp/tools.rs`, and 13 also waits until 03 and 07 have landed.
- 04, then 05, then 11, then 12. They edit the same optimizer files.
- 07.
- 08.
- 09, then 10. Spec 10 needs code that 09 moves out of `src/character/live_gear.rs`.
- 06 last, after 01, 02, 04, 05 and 11 have landed, and after 12 if possible. It writes the owner's live character, so run it with the owner, not unattended.

## Follow-ups found while writing, not specced yet

- Pass 5 treats any uptime claim that cites an item with on-kill mana as full mana sustain (`src/guardrails/pass5_sustain.rs:146-154`): a "Killed Recently" claim citing the bow passed with 15.1/s mana cost against 5.7/s recovery. Close it with one negative test.
- The act-4 starter armour rolls ES recharge instead of resists, because the "maximum energy shield" priority includes `EnergyShieldRegeneration` (`profiles/starter_gear.toml:141-150`). This causes most act-4 resist failures.
- Derived act-1 and act-2 trees keep every Spirit skill (`src/guardrails/milestone_prefix.rs:237-285`), so they reserve 90 Spirit against 30 and fail Pass 3.
- Three act failures are attribute-only and would pass with per-act attribute choices.
- The quest reward label "+4 Weapon Set Passive Skill Points" (`src/copilot/quest_tracker.rs:89`, `src/db/query_extract.rs:265`) leaves out the 4 regular points the same books grant. Display only.

Checked and not a bug: the passive point budget. Each book grants 2 regular and 2 weapon-set points, and every weapon-set node still spends a regular point. PoB2 (`Build.lua:1051-1058`) and `src/tree/legality.rs:595-597` count it the same way, so spec 09's first open question needs no change.

## How to build one

- Read `AGENTS.md` and the ADRs it names before editing; they win over anything a spec says.
- Each spec's header names the commit its line references were taken at. Re-check them before editing.
- Add the one behavioral test the spec names, in the existing test file it names. Watch it fail on the unchanged code, then pass.
- Run the gates the spec lists. Every spec needs `make check`, `make check-full` and `make promises`; specs that touch `web/` also need `make ui-smoke` and a screenshot of each changed UI state.
- Work on copies of anything under `builds/`. Those files are the owner's live characters and are gitignored.
- Delete the spec file in the same commit that lands its test (ADR-0001). Delete this README with the last spec.

## Spec format

Every spec has these sections, in this order:

1. Header: one line each for status, depends on, files touched, and which other specs it can be built in parallel with.
2. Goal: the user-visible outcome in one or two sentences.
3. Evidence: measured numbers that show the problem, with the command that produced them.
4. Current behavior: how the code works today, with `path:line` references.
5. Design: exact interfaces (Rust signatures, JSON schemas, CLI flags, MCP tool schemas, UI states), the algorithm, and edge cases.
6. Out of scope.
7. Build steps: ordered, file by file.
8. Verification: the one behavioral test (file, name, and the plausible wrong implementation it catches), the end-to-end check with commands and expected numbers, and the gates.
9. Done when: a checklist.
10. Open questions: decisions only the owner can make, each with a recommended answer.
