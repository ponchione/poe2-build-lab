# Copilot upgrade specs

These specs turn poe2lab into a faster build-crafting copilot. They let an LLM question any passive pick in one call, make the optimizer's picks better and explain them, and keep the live character sheet honest. Each spec is self-contained: one builder agent can implement it from the spec, `AGENTS.md`, and the code.

## Open specs and build order

A spec's file is deleted in the commit that lands it.

- [06 Repair the deadeye plan](06-deadeye-plan-repair.md): a build task, not a tool change. Use the improved tools to produce a plan that passes every guardrail and keeps as much DPS as possible, then let the owner choose.
- [21 Pass 5 counts claimed sustain as a measured rate](21-pass5-claimed-sustain-is-a-rate.md): a "Killed Recently" claim citing the bow, or any claim citing Arcane Alchemy, turns the live sheet's real mana failure (15.1/s against 5.7/s) into a pass. Count only claimed flasks, at their PoB2 rate times uptime.
- [22 Starter gear stops treating ES Recharge Rate as maximum Energy Shield](22-starter-gear-es-recharge-mapping.md): one mapping line makes every starter armour piece roll Recharge Rate instead of a resist. Fixing it clears 4 of the 5 act-4 survivability errors on the deadeye plan.
- [23 Derived act plans fit their Spirit budget](23-derived-acts-fit-spirit.md): derived act-1 and act-2 plans and in-game guides keep three Spirit skills on 30 Spirit (−60 unreserved).
- [24 Attribute choices satisfy every staged act](24-staged-attribute-repair.md): Poisonburst Arrow is short on Dex at acts 2 to 4 while act 6 has 80 Str to spare. Four Str-to-Dex flips fix all three for −1.6% act-6 TotalEHP.

21 to 24 can all start now. 21 and 23 both edit `src/guardrails/mod.rs`, so rebase the second one onto the first.

Run 06 with the owner, not unattended, because it writes the owner's live character. Run it after 21 to 24 land, because they change which plans pass and what the act guides say.

## Landed

- 01 MCP `what_if` tool: `6a171a8`
- 02 Headline output for `eval` and `audit`: `a92685b`
- 03 Optimizer pick provenance: `58e0fdc`
- 04 Re-test attribute-only picks: `a1322ae`
- 05 Honest `optimize --out` description: `dd4f8f3`
- 07 Live gear upgrade list: `4a174e8`
- 08 Live Spirit quest capture: `65ef6e0`
- 09 Live attribute and respec capture: `137a9bd`
- 10 Live flask and charm uptime: `6f37bd3`
- 11 Keep the attribute picks of required nodes: `cb4014e`
- 12 Report guardrails at every staged act: `64d8862`
- 13 Headline output for the remaining tools: `4eed00a`
- 15 Weapon-set moves leave the PoB2 worker's build changed: `a71dd63`
- 16 Provenance records the attribute of every generic attribute node: `3f9f71e`
- 17 Compact staged audits in the optimize headline: `5effca4`
- 18 Live tree resync keeps socketed jewels: `5695364`
- 19 Live banners stop covering the workbench: `77de419`
- 20 Drop the `store::CharacterProfile` re-export: `dd0cf8c`

## Dropped

- 14 Pass 5 on-kill mana. PoB2 stores mana per kill but never turns it into a rate, Client.txt logs no kills, and the deadeye live sheet's mana failure is real: it would need about 1.9 kills per second without a break. The owner dropped it on 2026-12-20. The loophole it found is spec 21.

## Follow-ups found while writing, not specced yet

- With 21 to 24 in, the seed-0 deadeye plan's remaining earlier-act failures are real plan problems for spec 06: act1 mana sustain (11.3/s against 5.1/s) and act4 Fire resistance (45% against 50%; seven single-resist rolls cannot give Fire and Lightning three each).
- Stage 4b has no EHP limit. On the deadeye plan at seed 7, noise 0.1, it dropped Pure Energy (2254) for +9.21% FullDPS and −6.42% TotalEHP. With Staunching also dropped, the run ends +12.3% FullDPS and −7.4% TotalEHP, and it still passes every guardrail. Spec 04 said to revisit this if a run showed a large EHP loss. A limit would be one extra check where trials are accepted (`src/optimizer/attr_prune.rs:425-429`). The owner decides.
- The quest reward label "+4 Weapon Set Passive Skill Points" (`src/copilot/quest_tracker.rs:93-94`, `src/db/query_extract.rs:265`) leaves out the 4 regular points the same books grant. Display only.

Checked and not a bug: the passive point budget. Each book grants 2 regular and 2 weapon-set points, and every weapon-set node still spends a regular point. PoB2 (`Build.lua:1051-1058`) and `src/tree/legality.rs:595-597` count it the same way, so spec 09's first open question needs no change. The owner reports that none of the deadeye character's passives are in a weapon set yet, which matches the log.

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
