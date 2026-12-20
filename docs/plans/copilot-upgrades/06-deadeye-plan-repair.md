# 06 Repair the deadeye plan

- Status: proposed, not started. A build task, not a tool change. Source references are at `5c5ed08`; measurements used a `target/release/poe2lab` built at 06:15 ET on 2026-12-20, after `c75038b` and before `5c5ed08`.
- Depends on: 01 (`what-if`), 02 (`--detail headline`), 03 (provenance sidecar and `node --spec`), 04 (Stage 4b attribute-only prune), 05 (generated status line) and 11 (the optimizer keeps the four live attribute picks), all landed and built into `target/release/poe2lab`; also 12 if it has landed (per-act audits in the optimize report replace the four `audit --milestone` calls per candidate). With 11 in, the swap repair below should find nothing to swap; keep it as a check.
- Files touched: no tracked file except deleting this spec (and the README if this is the last spec). After the owner chooses, and only then: `builds/deadeye-dogfood/spec.toml`, `builds/deadeye-dogfood/spec.provenance.json` (new), the description line of `builds/deadeye-dogfood/live.toml`, the `notes` of `builds/deadeye-dogfood/character.toml`, `builds/deadeye-dogfood/export/*`, the installed copies in the Windows BuildPlanner folder, and a new backup directory.
- Parallel with: nothing; build it last. Specs 07 to 09 never write the plan, but do not run this while another agent writes under `builds/deadeye-dogfood/`.

## Goal

The owner's Deadeye (`deadeye-dogfood`, in game Act 1 level 15) gets an act-6 plan that passes every guardrail, keeps every passive and attribute choice already allocated in game, and keeps as much FullDPS as possible. The owner picks it from a table of at most 3 candidates that also says why each dropped pick (Arcane Alchemy and the rest) is gone. Every file and in-game guide stops claiming "all 6 balanced guardrails passing" for a plan that fails.

## Evidence

Measured on copies under `/tmp/spec06/` (never on `builds/`), 5 to 8 optimize runs in parallel with other agents running, so wall times are inflated:

```bash
B=target/release/poe2lab
cp builds/deadeye-dogfood/spec.toml /tmp/spec06/plan.toml
$B audit /tmp/spec06/plan.toml --json
$B optimize /tmp/spec06/plan.toml --json --out /tmp/spec06/s0.toml
$B optimize /tmp/spec06/plan.toml --seed 3 --exploration-noise 0.1 --json --out /tmp/spec06/s3.toml
$B sensitivity /tmp/spec06/plan.toml --json
$B export /tmp/spec06/c_s3/spec.toml --out /tmp/spec06/c_s3/export --json
$B audit /tmp/spec06/c_s3/spec.toml --milestone act3 --json
```

`/tmp/spec06/c_s3/` held the swapped seed 3 spec (see the swap repair below) as `spec.toml`, next to a copy of `builds/deadeye-dogfood/spec.act1.toml`.

Current plan (`builds/deadeye-dogfood/spec.toml`, act6, balanced, level 62, 85/85 points, 4/4 ascendancy): `passed: false`, only Pass 4 fails with `BELOW_ELEMENTAL_RESIST_FLOOR` for Cold 60% and Lightning 63% against the act-6 floor of 70%. FullDPS 10701.2, TotalEHP 7043.6, Life 1734, ES 803, Mana 547, Str/Dex/Int 122/129/57 against requirements 57/109/54 (Hawker's Jacket needs 54 Int).

Optimize from a copy of the current plan, 20 runs (seed 0 at noise 0; seeds 1 to 12 at 0.1; seeds 1 to 5 at 0.2; seeds 1 and 2 at 0.05). Every run passed every guardrail at act6 and kept all 19 `tree.required` nodes. They produced 11 distinct results:

| Seed, noise (same result) | FullDPS | TotalEHP | Cold/Light | Str/Dex/Int | Live attribute nodes flipped | Wall |
|---|---|---|---|---|---|---|
| 3, 0.1 (3, 0.2) | 10593.1 | 8057.6 | 70/71 | 107/141/57 | 10909 Int to Str | 22.0 to 25.4 s |
| 12, 0.1 | 10095.6 | 7450.9 | 70/71 | 77/186/57 | 10909 Int to Str | 29.5 s |
| 5, 0.1 (11, 0.1) | 9678.6 | 8531.8 | 73/71 | 107/129/57 | 1140 Str to Dex, 10909 Int to Dex | 25.8 s |
| 5, 0.2 | 9678.6 | 8497.7 | 73/71 | 102/129/57 | same as above | 29.2 s |
| 0, 0 | 8267.3 | 7458.2 | 71/74 | 137/129/57 | 1140 Str to Dex | 30.6 s |
| 8, 0.1 | 8267.3 | 7203.4 | 71/74 | 137/129/57 | 1140 to Dex, 10909 to Str | 32.6 s |
| 9, 0.1 | 8249.6 | 7144.3 | 71/74 | 127/129/57 | 1140 to Dex, 10909 to Str | 22.3 s |
| 4, 0.2 | 8214.7 | 7851.2 | 71/72 | 112/132/57 | 1140 Str to Dex | 36.7 s |
| 7, 0.1 (4 and 6, 0.1) | 7674.0 | 7252.0 | 71/74 | 132/129/57 | 1140 Str to Dex | 17.6 s |
| 1, 0.1 (10, 0.1; 1, 0.05; 1, 0.2) | 7290.7 | 7992.5 | 71/71 | 152/129/57 | 1140 Str to Dex | 23.0 s |
| 2, 0.1 (2, 0.05; 2, 0.2) | 7206.6 | 8381.7 | 71/71 | 147/129/57 | 1140 to Dex, 10909 to Dex | 21.8 s |

- Only two results are not beaten on both FullDPS and TotalEHP by another: seed 3 (10593.1, 8057.6) and seed 5 at 0.1 (9678.6, 8531.8). Seed 3 is −1.0% FullDPS and +14.4% TotalEHP against the current plan, but its Cold resist sits exactly on the 70% floor. Seed 5 is −9.6% and +21.1%.
- The seed decides the result far more than the noise level: seeds 1, 2 and 3 gave identical results at 0.05, 0.1 and 0.2; only seeds 4 and 5 changed between 0.1 and 0.2.
- Why seed 3 differs from seed 0: noise reorders the first greedy steps. Seed 3 took Master Fletching (7 points), First Principle of the Hollow (14 points, +5% Cold and Lightning) and Wrapped Quiver (4), then Embracing Frost (13 points, +10% Cold and +1% max Cold, reached through Lucidity, +15 Int). That made the build pass at 57 of 85 points, and it spent the last 28 points on 7 DPS notables (Honed Blade, Staggering Palm, Material Solidification, Falcon Technique, Blinding Strike, Stylebender, Agile Succession), four of which the current plan also has. Seed 0 spent 8 steps and 54 points on barrier picks and passed only at 73 of 85 points.
- Seed 3 against the current plan drops 12 notables: Overwhelm, Essence of the Mountain, Flow State, Saqawal's Hide, Staunching, Ricochet, Remorseless, Arcane Alchemy, Step Like Mist, Flow Like Water, Saqawal's Talon and Mindful Awareness. It adds 7: Embracing Frost, Master Fletching, Staggering Palm, First Principle of the Hollow, Lucidity, Agile Succession and Stylebender. All six weak picks are gone (46224, 49799, 60738, 37408, 40068, 32683). Seed 5 drops 8 notables, but keeps Staunching 37408 and its travel node 60738. Across all 20 runs, Arcane Alchemy 46224 and its travel node 49799 were always dropped, and Staunching survived in 7 runs.
- Every one of the 20 runs that were not anchored on the plan changed the attribute choice of at least one generic attribute node the owner already allocated. In game that costs a respec.
- Swap repair: put each flipped live node back to its live choice and flip the earliest planned non-live generic node that has that choice to the attribute the optimizer wanted. Attribute totals stay the same. Seed 3 needs one swap (10909 back to Int, 61312 Int to Str). Seed 5 needs two (1140 back to Str with 24825 to Dex; 10909 back to Int with 16460 to Dex). Re-audited, both pass with FullDPS and TotalEHP identical to the unswapped runs (10593.05/8057.59 and 9678.64/8531.80).
- Anchoring on the current plan does not work. With the plan's 79 other main-tree nodes passed as `--required`, the optimizer had 6 free points (4.65 s). It took Arcane Alchemy again, plus Agile Succession and Subterfuge Mask, and failed Pass 3 `STARTER_GEAR_RESOURCES_FAILED` and Pass 4 (Cold 60%, Lightning 63%) at FullDPS 11153.0 and TotalEHP 8024.8. The earlier hand repair (drop {49799, 46224}, move 12253 and 13411 from Str to Int, add 24070 and 58397; measured at `5ddba70`, see spec 04) also still fails Pass 4. The resist has to come from elsewhere in the tree.
- Staged exports of the current plan, seed 3 and seed 5 (each copied next to `spec.act1.toml`) were legal at every milestone, each tree contained the previous one, and allocated nodes kept their attributes from one milestone to the next. Without the swap, the seed 3 export changes 10909 (`dexterity31`) from Int at act1 to Str at act2.
- Staged audits (`audit --milestone actN`) pass at act5 only for the current plan, act6 only for seed 3, and act3, act5 and act6 for seed 5. Act1 fails `STARTER_GEAR_SURVIVABILITY_FAILED` for all three, because it comes from the unchanged `spec.act1.toml` override. The other failures are mostly starter-gear resources and attribute requirements on the derived gear.
- Gear: the `sensitivity` probe "+10% to all Elemental Resistances" on the current plan gives TotalEHP 7621.9 (+8.2%) with no DPS change. That alone would lift Cold to 70% and Lightning to 73%. The per-slot ranking from `5c5ed08` was not in the binary used here, so it is unmeasured.
- The in-game guides are stale and contradict each other. `builds/deadeye-dogfood/export/*.build` and the installed copies are byte-identical and dated Dec 19 16:07, older than `spec.toml` (20:14). The act1 guide sets 1140 and 15507 to Str and 48401 and 10909 to Int. The act2 to act6 guides set 1140 to Dex and 15507, 48401 and 10909 to Str. The act6 guide also lacks the three quest passives that a fresh export of the current plan includes.
- The false claim appears in `builds/deadeye-dogfood/spec.toml:9`, `live.toml:10`, `character.toml:19` (`notes`) and in the act2 to act6 `.build` files, both local and installed. The act1 `.build` takes its description from `spec.act1.toml` ("exact 19-pt prefix of Act 6 Deadeye plan"), which is still true.

## Current behavior

- Plan files: `spec.toml` is the act-6 target (`meta.milestone = "act6"`, 85 points); `tree.required` holds the 18 nodes allocated in game plus 11826 Heavy Ammunition, the next point. `spec.act1.toml` is a partial override whose tree is those 19 nodes plus class start 50459 and quest passive 46213. `live.toml` is the live sheet: level 15, 18 nodes plus 50459, written by the companion from Client.txt. `character.toml` has `current_milestone = "act1"` and `active_spec = "spec.toml"`.
- Earlier milestones are derived, not stored. `BuildSpec::load_with_milestone` merges a sibling `spec.<milestone>.toml` if one exists (`src/buildspec/schema.rs:597-631`). Otherwise `derive_milestone_variant` and `derive_milestone_tree_only` (`src/guardrails/milestone_staging.rs:85-133`) cut the target tree to the milestone's point cap. `select_main_set0_prefix` (`src/guardrails/milestone_tree.rs:232-278`) follows `tree.allocation_order` first and falls back to BFS. Levels and caps come from `profiles/milestones.toml:22-106` (act1 16, act2 32, act3 40, act4 53, act5 60, act6 62). `resolve_milestones_to_stage` (`src/export/staging.rs:49`) stages act1 up to the target, so early-maps and endgame are not staged for this act-6 plan.
- The UI's act bar reads `staged_milestones` and the progression drawer reads `tree_progression`, both built from `spec.toml` and its sibling overrides (`src/ui/api_overview.rs:202-231`, `src/ui/api_milestone.rs:235-290`, `src/ui/tree_progression.rs:41`). `live_tree_diff` compares `live.toml` with the plan staged at the compared milestone (`src/ui/api_overview.rs:232`, `:400-421`). The overview cache key includes the signatures of `spec.toml`, `live.toml`, `character.toml` and the char dir's other `.toml`/`.json` files, which are not read recursively (`src/ui/api_overview.rs:84-92`, `src/ui/api_pool.rs:192-226`). An external write therefore refreshes the UI. Today: act1 to act6 point counts 19/39/51/68/79/85, act1 `has_override: true`, `live_tree_diff` at act1 `only_in_planned [11826, 46213]`, `only_in_live []`, `tree_progression.next_step_index 19` (11826 Heavy Ammunition).
- Live attribute choices are copied from the plan, not observed: `find_planned_attr_choice` (`src/character/live_gear.rs:408-418`). Client.txt does not log them (spec 09).
- The optimizer keeps `tree.required` nodes but not their attribute choices. `solve_attributes` (`src/optimizer/attrs.rs:42`) re-solves every allocated generic node (`collect_allocated_generic_nodes`, `:678`), and the final starter-gear reconcile may change them again.
- `optimize` writes only `[tree]` changes (`nodes`, `attributes`, `allocation_order`); items, skills, config and answers parse to the same values as the input (checked on seeds 0, 3 and 5).

## Design

### Decisions

- Keep all 19 `tree.required` nodes (the 18 allocated plus 11826) and the live attribute choices: Str on 1140 and 15507, Int on 48401 and 10909. Changing an allocated node or its attribute costs the owner a respec. 11826 stays because `spec.act1.toml` and the installed act1 guide already show it, and the owner may take it before choosing. Respec cost against the live tree is therefore a gate (must be zero), not a ranking term.
- Keep strictly to the tree: gear, gems, ascendancy (no `--enumerate-ascendancy`), anoint (no `--apply-anoint`) and config stay as in the current plan. The act-6 items are an assumption about loot. Raising their resists until the audit passes is assuming better drops, the PoB-warrior pattern ADR-0004 forbids. Trees are only comparable at fixed gear. The tree is what the owner commits to, and gear upgrades on real gear are spec 07's job. The owner message states the +10% all-resist fact so the trade-off stays visible.
- Search wide on seeds: seed 0 at noise 0, seeds 0 to 23 at 0.1, and seeds 1 to 8 at 0.2. That is 33 runs, 8 at a time, about 3 to 5 minutes. The seed decides the result far more than the noise level, so a third noise value is not worth its runs. Build steps 3 to 8 have a hard stop of 20 minutes of wall time.
- Restore live attribute choices by the swap rule in Evidence, never by editing totals. Attribute totals do not change, so the act-6 numbers stay identical, and the staged export check proves no milestone asks for a respec. The provenance sidecar then reports those nodes as "attribute changed after the run", which is honest.
- Staged consistency is a gate. Every staged milestone must be legal and contain the previous milestone's tree, and no allocated node may change attribute between milestones. `spec.act1.toml` stays unchanged and must stay a subset of the new plan. Guardrail passes at act2 to act5 are reported but not a gate: the optimizer only targets act6, and the current plan passes only act5.
- What "better" means, in order: pass the gates below; drop duplicates and any candidate another eligible candidate matches or beats on both FullDPS and TotalEHP; rank the rest by FullDPS, treating results within 2% FullDPS as tied and breaking ties by higher TotalEHP. The owner's goal is damage, and the gates already hold the ADR-0004 survivability floors. 2% is less than one DPS notable is worth. Points (85/85) and respec cost (zero) are gates, not ranking terms.
- Search floor: if the best eligible candidate is below 9631 FullDPS (90% of the current 10701.2), run seeds 24 to 47 at 0.1 before showing anything. If none reaches it after that, show the best anyway and say so.
- Clean up the false claims once, by hand, in this task: spec 05 assigns that cleanup here. After that, spec 05's generated status line is the only claim a plan carries.

### Gates (a candidate is eligible only if all hold)

1. The optimize report has `passed: true`, `engine_unverified: false`, and no `APPLIED_STATE_MISMATCH` anywhere in its output.
2. After the swap, `audit <cand> --json` exits 0 at act6 balanced, with FullDPS and TotalEHP within 0.01 of the run's values.
3. `check-tree <cand> --json` gives `legal: true`, `budget.total_points_used 85` of 85 and `ascendancy_points_used 4` of 4.
4. All 19 `tree.required` ids are in `tree.nodes`, and the four live attribute nodes have their live choices.
5. The candidate differs from the current plan only in `[tree]` `nodes`, `attributes` and `allocation_order`, plus `meta.description`.
6. The staged export (candidate copied as `spec.toml` next to a copy of `spec.act1.toml`) has `tree_legal: true` for act1 to act6. Each milestone's passive ids contain the previous milestone's, no id present in two consecutive milestones changes its `additional_text`, and the act1 file comes from `override_file`.

### Owner message (the only thing shown before the choice)

At most 25 lines. First line: "Your act-6 plan fails the resist floor (Cold 60%, Lightning 63%, need 70%). These plans pass every guardrail and keep your 18 allocated passives and their attribute picks, so no respec." Then a table with the current plan as a reference row and up to 3 shortlisted candidates:

| # | Plan | FullDPS | TotalEHP | Cold/Light res | Acts 2-6 passing audit | Notables out/in |
|---|---|---|---|---|---|---|
| now | current (fails act6) | 10701 | 7044 | 60/63 | 1 of 5 | |
| 1 | seed 3 (recommended) | 10593 (−1.0%) | 8058 (+14.4%) | 70/71 | 1 of 5 | 12/7 |
| 2 | seed 5 | 9679 (−9.6%) | 8532 (+21.1%) | 73/71 | 3 of 5 | 8/6 |

These rows are today's measurements, as an example. Stage 4b and the larger sweep will change them. Under the table, one line per candidate starts "Drops:". It names each dropped notable of the current plan with its reason, taken from that notable's `what-if --explain` row on the current plan. Example: "Arcane Alchemy and its travel node: 0 DPS, 0 EHP, only +10 Int for Hawker's Jacket; attribute nodes cover Int now". A second line starts "Adds:" and names each new notable with its provenance `why`, shortened. Example: "Embracing Frost: guardrail pick, +10% Cold res closes the Cold gap". It also names any travel notable that holds up a requirement, for example "Lucidity: path to Embracing Frost, also +15 Int". Then one line on gear: "+10% to all elemental resistances on your act-6 gear would also fix the current tree (EHP +8%), but the plan does not assume loot you have not found." Last line: "Reply 1, 2, 3 or keep. Also confirm in game: 1140 and 15507 are Str, 48401 and 10909 are Int." If the shortlist has more than 3 entries, keep the highest FullDPS, the highest TotalEHP, and the best FullDPS% plus TotalEHP% against the current plan.

### Writes after the owner chooses

- Backup first: `builds/deadeye-dogfood/backups/pre-06-<UTC yyyymmddThhmmssZ>/` with `spec.toml`, `spec.act1.toml`, `live.toml`, `character.toml`, `spec.provenance.json` if present, `export/`, and `installed/` holding the six installed `deadeye-dogfood_0*.build` files. The UI does not scan subdirectories (`src/ui/api_pool.rs:192`). Do not use `snapshot save`: it rewrites `live.toml`.
- `spec.toml`: the chosen candidate after the swap. Its description keeps spec 05's generated first line, and the prose line becomes `Act 1-6 (Pre-Maps) Deadeye Poisonburst Arrow`.
- `spec.provenance.json`: the candidate's sidecar, copied unchanged.
- `live.toml`: change only the value on the `description =` line to `Act 1-6 (Pre-Maps) Deadeye Poisonburst Arrow`, with a text edit, never by re-serializing the file. Leave every other line alone; the Spirit problem on the live sheet belongs to spec 08.
- `character.toml`: `poe2lab char update deadeye-dogfood --notes "Act 1-6 (Pre-Maps) Poisonburst Arrow Deadeye optimized via poe2lab"`.
- `export/` and the installed guides: `poe2lab export --char deadeye-dogfood --install --json`. This also replaces the stale, contradictory act2 to act6 guides.
- `spec.act1.toml`: no change.
- If the owner answers "keep": make the backup, set the `spec.toml` description to `Act 1-6 (Pre-Maps) Deadeye Poisonburst Arrow (fails act6 Pass 4: Cold 60%, Lightning 63%)`, make the `live.toml` and `character.toml` edits above, and re-export with `--install` so the in-game guides stop contradicting the act1 guide.

### Edge cases

- The owner allocates 11826 before choosing: nothing changes, because every candidate already has it.
- A live attribute node has no swap partner (no planned non-live generic node with the wanted choice): put the live choice back without a partner and keep the candidate only if gates 2 to 6 still pass.
- The companion writes `live.toml` or `character.toml` while you work: read the file right before writing, write, then re-read and confirm only your line changed.
- Stage 4b drops a notable in a run: the sidecar's `run.dropped` names it. Quote that `why` in the "Drops:" line instead of an explain row.
- `export --install` reports a missing BuildPlanner folder: stop and ask; never pass `--create` for this.

## Out of scope

- Any code change. If a tool fails, report it; do not patch it here.
- The live sheet's Spirit quest capture (spec 08), live gear upgrades (spec 07), attribute and respec capture (spec 09).
- Guardrail failures at act1 to act5, the ascendancy choice, gems, items, anoint, and early-maps or endgame plans.
- Making the optimizer keep attribute choices of required nodes (see Open questions).

## Build steps

1. Preconditions. `target/release/poe2lab what-if --help` works, `target/release/poe2lab node --help` lists `--spec`, and `audit --help` lists `--detail`. If any is missing, stop and report; do not build while the UI server runs from `target/release`. Read the owner's current files and confirm the Current behavior facts still hold (19 required, live 18 nodes, live attribute choices). If `live.toml` now has more nodes, add the new ones to `tree.required` of the base copy, together with their attribute choices.
2. Scratch, from the repo root. `B=target/release/poe2lab; W=.git/poe2-verify/06-deadeye; mkdir -p $W/base $W/runs`. Copy `builds/deadeye-dogfood/spec.toml` and `spec.act1.toml` into `$W/base/`. Baseline: `$B audit $W/base/spec.toml --json --detail headline > $W/base/audit.json` and `$B what-if $W/base/spec.toml --explain --json > $W/base/explain.json`.
3. Sweep, from the repo root. `export W`, then: `{ echo "0 0 n00"; for s in $(seq 0 23); do echo "$s 0.1 n10"; done; for s in $(seq 1 8); do echo "$s 0.2 n20"; done; } | xargs -P 8 -L 1 sh -c 'target/release/poe2lab optimize "$W/base/spec.toml" --seed "$0" --exploration-noise "$1" --json --out "$W/runs/s$0-$2.toml" > "$W/runs/s$0-$2.json" 2> "$W/runs/s$0-$2.err"'`. Each run also writes `s<seed>-<label>.provenance.json`. Expect 15 to 40 s per run.
4. Gate 1 on each report. For each survivor, apply the swap rule and write `$W/cand/<run>/spec.toml`, copy its sidecar to `$W/cand/<run>/spec.provenance.json`, and copy `$W/base/spec.act1.toml` next to it.
5. Gates 2 to 6 per candidate: `$B audit $W/cand/<run>/spec.toml --json --detail headline`, `$B check-tree $W/cand/<run>/spec.toml --json`, `$B export $W/cand/<run>/spec.toml --out $W/cand/<run>/export --json` (always pass `--out`; never `--install` here). Then `$B audit $W/cand/<run>/spec.toml --milestone actN --json --detail headline` for N = 2 to 5; with the gate 2 audit at act6 they fill the "Acts 2-6 passing audit" column.
6. Rank. Drop duplicates (same `tree.nodes` set) and dominated candidates, apply the 2% band, and apply the search floor (extend with seeds 24 to 47 if needed). Shortlist at most 3.
7. Dead-weight polish, at most 2 extra runs per shortlisted candidate. Run `$B what-if $W/cand/<run>/spec.toml --explain --json`. A row is dead weight when its `per_pt` is below 0.5 and its `terms` has no `resist`, `max_hit`, `recovery` or `clear` key. For each dead-weight row, re-run the same seed and noise with `--block <each notable id in that row>`, then run steps 4 and 5 on the result. Replace the candidate only if the new run beats or matches it on both FullDPS and TotalEHP.
8. Reasons. Match each current-plan notable missing from a candidate to the `$W/base/explain.json` row whose `remove` holds it. For each new notable, read `$B node <id> --spec $W/cand/<run>/spec.toml --json` and take `.provenance.why`. Write the owner message by the template and stop. Do not write under `builds/` until the owner answers.
9. After the answer: make the backup, then the writes, in the order listed in Design.
10. Verify (below), delete `$W`, delete this spec file, and commit only that deletion, plus the README if this is the last spec.

## Verification

### Acceptance checks before showing the owner (replaces the behavioral test)

- Every shortlisted candidate passes gates 1 to 6. Its numbers in the message come from the gate 2 audit of the swapped file, not from the optimize report.
- The current-plan row reproduces this spec's baseline: FullDPS 10701.2, TotalEHP 7043.6, Pass 4 failing on Cold 60% and Lightning 63%. If the baseline differs, stop: the plan changed under you.
- `git status --short` shows no tracked change, and none of your commands wrote under `builds/`: every `--out` path is under `$W`. The companion may still update `live.toml` and `character.toml` while the owner plays; that is not your write.
- Expected ranges after specs 01 to 05, unverified: the top eligible FullDPS lands between 9631 and 11500 and TotalEHP between 7400 and 8800. Every eligible candidate drops 46224 and 49799.

### End-to-end check after writing

- `$B audit --char deadeye-dogfood --json --detail headline` exits 0 with the chosen candidate's FullDPS and TotalEHP. `$B check-tree --char deadeye-dogfood --json` reports legal, 85/85, 4/4.
- `grep -rn "guardrails passing\|PoB2-verified" builds/deadeye-dogfood/*.toml builds/deadeye-dogfood/export/ "/mnt/c/Users/mitch/Documents/My Games/Path of Exile 2/BuildPlanner/"deadeye-dogfood_0*.build` prints nothing. The BuildPlanner path is the one found on this machine; confirm it with `$B doctor --json` (`candidate_build_planner_paths`).
- `cmp` shows each installed `.build` is identical to its `builds/deadeye-dogfood/export/` twin. In all six, `dexterity25` and `dexterity24_` say Strength and `dexterity23_` and `dexterity31` say Intelligence.
- UI, GET only: `curl -s http://127.0.0.1:3737/api/characters/deadeye-dogfood/overview`. Point counts are act1 to act6 19/39/51/68/79/85, act1 has `has_override: true`, and the act6 `set0` equals the new plan's `tree.nodes` minus the four ascendancy nodes 5817, 39723, 42416 and 61461 (88 ids; `set0` leaves out class start 50459). 1140 and 15507 are in `attributes.str`, and 48401 and 10909 in `attributes.int`, at every milestone. `live_tree_diff` is `only_in_planned [11826, 46213]` and `only_in_live []`. `tree_progression.next_step_index` is 19 at node 11826 with `total_points 85` and `live_allocated_count 18`. With `?milestone=act6`, `live_tree_diff.only_in_live` is `[]`. If a browser is available, hover one new notable and take a screenshot of the tooltip `Why:` line (spec 03).
- The backup directory holds all the listed files, and `cmp` against the originals passed before the writes.

### Gates

No code changes, so `make check`, `make check-full` and `make promises` are not required for this task. The deletion commit touches only `docs/`.

## Done when

- [ ] The owner chose from a message built by the template, with at most 3 candidates, the current plan as a reference row, and the Drops, Adds and gear lines.
- [ ] `builds/deadeye-dogfood/spec.toml` passes `audit` at act6, keeps the 19 required nodes and the four live attribute choices, and has `spec.provenance.json` next to it.
- [ ] No file under `builds/deadeye-dogfood/` and no installed `.build` claims "guardrails passing" or "PoB2-verified"; all six installed guides agree on the live attribute choices.
- [ ] The UI shows the new plan with the checks above; the backup exists.
- [ ] `.git/poe2-verify/06-deadeye/` is deleted, and this spec is deleted in its own commit (ADR-0001).

## Open questions

- Are 1140 and 15507 Str and 48401 and 10909 Int in game? Recommended: assume yes. The act1 guide said so and `live.toml` copied it; ask the owner to confirm in the message, and spec 09 will capture it in future.
- Rank DPS-first with a 2% tie band, or weigh EHP more? Recommended: DPS-first. The owner wants an insane build, and every eligible plan already clears the ADR-0004 floors. The table shows EHP so the owner can choose otherwise.
- Hold the plan to the guardrails at act2 to act5 too? Recommended: not in this task. Report them in the table. Make the allocation order guardrail-aware in a later tool spec, because the optimizer only targets act6 and the current plan passes only act5.
- Should `optimize` keep the attribute choices of generic nodes in `tree.required`? Recommended: yes, as a small follow-up tool spec. All 20 unanchored runs flipped at least one live node, and this task works around that by hand.
- Should the plan assume more resist on the act-6 gear instead of changing the tree? Recommended: no, for the ADR-0004 reason above; spec 07 handles real gear.
