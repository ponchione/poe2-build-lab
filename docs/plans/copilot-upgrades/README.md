# Copilot upgrade specs

These specs turn poe2lab into a faster build-crafting copilot. They let an LLM question any passive pick in one call, make the optimizer's picks better and explain them, and keep the live character sheet honest. Each spec is self-contained: one builder agent can implement it from the spec, `AGENTS.md`, and the code.

## Specs and build order

- [01 MCP `what_if` tool](01-mcp-what-if.md): test node adds and removes, or every branch of a tree, as deltas against the cached build in one call.
- [02 Headline output for `eval` and `audit`](02-slim-eval-audit-output.md): about 1 KB instead of 26 KB per call, so an LLM can iterate without drowning in JSON.
- [03 Optimizer pick provenance](03-optimizer-pick-provenance.md): record why each passive was picked, plus seed and revisions, where the UI, CLI and MCP can read it.
- [04 Re-test attribute-only picks](04-optimizer-attribute-only-prune.md): after the attribute stage, drop notables that were only taken for attributes and refill the points.
- [05 Honest `optimize --out` description](05-optimize-out-honest-description.md): stop writing "all guardrails passing" into specs that fail.
- [06 Repair the deadeye plan](06-deadeye-plan-repair.md): a build task, not a tool change. Use 01 to 04 to produce a plan that passes every guardrail and keeps as much DPS as possible, then let the owner choose.
- [07 Live gear upgrade list](07-live-gear-upgrade-list.md): price each gear affix against the item you wear (upgrade a roll, fill a free slot, or swap out a named weaker affix) instead of stacking it on top, and list the best next change per slot.
- [08 Live Spirit quest capture](08-live-spirit-quest-capture.md): record Spirit quest rewards from the `Achivement stored` line in Client.txt, so the live sheet stops showing Spirit −30 for a skill the player really runs.
- [09 Live attribute and respec capture](09-live-attribute-and-respec-capture.md): record which attribute you picked and notice refunds, which Client.txt does not log.

Build 03, 04 and 05 in that order; they edit the same optimizer files. 01 and 02 both edit `src/mcp/tools.rs`, so build them one after the other. 07, 08 and 09 are independent of the optimizer specs; 08 and 09 can run in parallel, and the second to land rebases a few shared hunks. Build 06 last, after 01 to 05 land.

## Follow-ups found while writing, not specced yet

- Live equip marks every flask and charm as always active (`src/character/live_gear.rs:201-215`), which causes the live sheet's three P2 errors and overstates TotalEHP (531 instead of 496 on the deadeye Act 1 sheet).
- Pass 5 ignores "Gain N Mana per enemy killed", so mana sustain fails on builds that rely on it. Count it only with an explicit kill-rate claim.
- The passive point budget counts weapon-set points as regular points. The game and PoB2 track them separately (2 of each per book).
- `optimize` changes the attribute picks of nodes in `tree.required`, which costs the player a respec. It should keep them.
- `supports`, `sensitivity` (95 KB) and `optimize` (121 KB) need headline modes like spec 02's.
- Staged plans only have to pass the guardrails at the final act; acts 2 to 5 can fail silently.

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
