# Copilot upgrade specs

These specs turn poe2lab into a faster build-crafting copilot. They let an LLM question any passive pick in one call, make the optimizer's picks better and explain them, and keep the live character sheet honest. Each spec is self-contained: one builder agent can implement it from the spec, `AGENTS.md`, and the code.

## Open specs and build order

A spec's file is deleted in the commit that lands it.

- [06 Repair the deadeye plan](06-deadeye-plan-repair.md): a build task, not a tool change. Use the improved tools to produce a plan that passes every guardrail and keeps as much DPS as possible, then let the owner choose.
- [15 Weapon-set moves leave the PoB2 worker's build changed](15-worker-weapon-set-move-leak.md): after a `what_if` patch moves a node into a weapon set, later rows and later `what_if` and `sensitivity` calls quietly compute a build without that node. Reproduces on the shadow fixture.
- [16 Provenance records the attribute of every generic attribute node](16-provenance-greedy-attribute.md): a greedy-picked lone attribute node makes a freshly written plan report `tree_changed: true`.
- [17 Compact staged audits in the optimize headline](17-compact-staged-audit-headline.md): `staged_audits` is 3.5 KB of the headline and leaves spec 13's size test 244 B of room. Cut it to about 1.6 KB.
- [18 Live tree resync keeps socketed jewels](18-tree-resync-keeps-jewels.md): a resync drops live jewels, and fails outright when the share code has its own jewel.
- [19 Live banners stop covering the workbench](19-banners-stop-covering-workbench.md): the attribute-picks form covers the inspector tabs and the tree toolbar. Move banners into normal flow and put the form in a dialog.
- [20 Drop the `store::CharacterProfile` re-export](20-drop-store-profile-reexport.md): an ADR-0007 leftover from spec 09.

15 to 20 touch different files and can all start now. Spec 15 and spec 17 both add to `tests/mcp_tests.rs`, so rebase the second one onto the first.

Run 06 with the owner, not unattended, because it writes the owner's live character. It can run now; running it after 15 and 16 is safer, because it uses `what_if` and writes the first provenance sidecar under `builds/`.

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

## Dropped

- 14 Pass 5 on-kill mana. PoB2 stores mana per kill but never turns it into a rate, Client.txt logs no kills, and the deadeye live sheet's mana failure is real: it would need about 1.9 kills per second without a break. The owner dropped it on 2026-12-20. The loophole it found is the first follow-up below.

## Follow-ups found while writing, not specced yet

- Pass 5 treats any uptime claim that cites an item with on-kill mana as full mana sustain (`src/guardrails/pass5_sustain.rs:146-154`): a "Killed Recently" claim citing the bow passed with 15.1/s mana cost against 5.7/s recovery. Close it with one negative test.
- The act-4 starter armour rolls ES recharge instead of resists, because the "maximum energy shield" priority includes `EnergyShieldRegeneration` (`profiles/starter_gear.toml:141-150`). This causes most act-4 resist failures.
- Derived act-1 and act-2 trees keep every Spirit skill (`src/guardrails/milestone_prefix.rs:237-285`), so they reserve 90 Spirit against 30 and fail Pass 3.
- Some act failures are attribute-only and would pass with per-act attribute choices. Since spec 11 keeps 1140 on Str, seed 0 on the deadeye plan fails act2 only on Dex 50 of 57 and act3 only on Dex 65 of 70 (`staged_audits` marks act3 `attribute_only`).
- Stage 4b has no EHP limit. On the deadeye plan at seed 7, noise 0.1, it dropped Pure Energy (2254) for +9.21% FullDPS and −6.42% TotalEHP. With Staunching also dropped, the run ends +12.3% FullDPS and −7.4% TotalEHP, and it still passes every guardrail. Spec 04 said to revisit this if a run showed a large EHP loss. A limit would be one extra check where trials are accepted (`src/optimizer/attr_prune.rs:425-429`). The owner decides.
- The quest reward label "+4 Weapon Set Passive Skill Points" (`src/copilot/quest_tracker.rs:89`, `src/db/query_extract.rs:265`) leaves out the 4 regular points the same books grant. Display only.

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
