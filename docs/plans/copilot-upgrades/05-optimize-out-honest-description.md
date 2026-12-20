# 05 Honest `optimize --out` description

- Status: proposed, not started. Line references are at `c75038b`; `src/optimizer/pipeline.rs` and `src/optimizer/solve.rs` are unchanged at `5c5ed08`, but specs 03 and 04 move lines in both.
- Depends on: 03 (`ProvenanceRun`, `RunAudit`, `RunTool`, and the run record built in `pipeline.rs` and `solve.rs` before the spec is written). 04 only adds fields to the same reports; this spec does not use them. If 03 has not landed, build it first.
- Files touched: `src/optimizer/run_status.rs` (new), `src/optimizer/mod.rs`, `src/optimizer/pipeline.rs`, `src/optimizer/solve.rs`, `tests/milestone5_tests.rs`.
- Parallel with: 01, 02, 07, 08, 09. Build after 04. Spec 06 does the one-time cleanup of the owner's deadeye files described below.

## Goal

A spec written by `optimize --out` or `solve-tree --out` starts its `meta.description` with one generated line that states what that run actually found (PASS, or FAIL with the failing checks, or not audited), replacing any line an earlier run generated. A failed run can no longer hand on an "all guardrails passing" claim as the newest word on the build, in the spec or in the in-game `.build` export.

## Evidence

```bash
cp builds/deadeye-dogfood/spec.toml /tmp/p05/deadeye.toml
target/release/poe2lab optimize /tmp/p05/deadeye.toml --max-main-points 50 --json --out /tmp/p05/fail.toml > /tmp/p05/fail.json
grep -n description /tmp/p05/fail.toml
target/release/poe2lab audit builds/deadeye-dogfood/spec.toml --json
```

- The 50-point deadeye run reported `passed: false` with three errors: Pass 3 STARTER_GEAR_RESOURCES_FAILED, Pass 4 BELOW_ELEMENTAL_RESIST_FLOOR for Cold 60% and Lightning 56% against 70% (FullDPS 5077.6, TotalEHP 6769.5, 50/85 points). The written TOML still says `description = "Act 1-6 (Pre-Maps) Deadeye Poisonburst Arrow — 100% PoB2-verified, all 6 balanced guardrails passing"`.
- The warrior required-only test spec with `clear_dps_floor = 1e9` (test options, seed 20261212): `passed: false`, `audit_passed: true`, clear DPS 2410.1 against the floor, 46/85 points, 3.4 s. The written spec keeps `"Clean legal Act 6 Warrior baseline passing all 6 guardrail passes"`.
- `audit` on the owner's current plan fails Pass 4 (Cold 60%, Lightning 63%; FullDPS 10701.17, TotalEHP 7043.64), yet the same claim sits in `builds/deadeye-dogfood/spec.toml:9`, `builds/deadeye-dogfood/live.toml:10`, the `notes` of `builds/deadeye-dogfood/character.toml:19`, the five exports `builds/deadeye-dogfood/export/deadeye-dogfood_0{2..6}_act{2..6}.build`, and the installed copies in the Windows `Documents/My Games/Path of Exile 2/BuildPlanner/` folder, where the game shows it.
- Other characters carry concept prose worth keeping, for example `builds/sorc-varashta/spec.toml:17`: `"Zero-Djinn Sorceress (Disciple of Varashta): Staff+Focus, 60% ES-as-Armour, 100% Elem MoM, CI, Flameblast nuclear cannon + Fireball clear"`.

## Current behavior

- `optimize_spec_with_supervisor` (`src/optimizer/pipeline.rs:24-196`) clones the input spec through every stage, so `meta` (including `description`) is copied unchanged. After the final audit (`:137-162`) it writes `current_spec` with `write_optional_buildspec` (`:164`, `src/optimizer/helpers.rs:50-59`; spec 03 renames it `write_optional_outputs`) whatever `audit_outcome.passed` says. The aborted path (`:47-77`) writes nothing.
- `solve_tree_with_supervisor` (`src/optimizer/solve.rs:21-112`) has no audit and writes at `:85-86` the same way.
- `FinalAuditOutcome` (`src/optimizer/finalize.rs:46-55`) holds `passed = audit_passed && clear_dps_floor_met` (`:225-226`). Spec 03's `RunAudit::from_final` copies those flags, the clear DPS and floor, FullDPS, TotalEHP, points and the error findings grouped by pass and code into `ProvenanceRun.audit`.
- `meta.description` (`src/buildspec/schema.rs:199-213`) is free text. Readers: the GGG `.build` exporter (`src/export/ggg_build.rs:387`), which the game shows in its build planner; `src/export/live_notes.rs:77`, which appends a live summary to that exported text; and LLMs reading the spec. Writers: `char new` (`src/character/store.rs:490-495`, prose without claims), whoever edits the file, and the optimizer by copying. The UI's "from planned" live init (`init_live_spec_sync`, `src/ui/live_ops.rs:99-135`) builds `live.toml` from the planned spec, which is how the claim reached `live.toml`.

## Design

### Decisions

- Keep the input description as prose and put one generated status line first. Dropping the description would throw away concept prose like the sorceress line; leaving it alone keeps a stale claim as the newest statement. The generated line is the only thing the optimizer asserts.
- The status line is generated on every run, pass or fail, from `ProvenanceRun` (spec 03), so the description, the sidecar's `run.audit` and the JSON report agree. Any earlier generated line is removed first, so lines never stack.
- PASS means `passed` (audit and clear DPS floor), not `audit_passed`.
- The line carries no date or revision: the sidecar holds those, and leaving them out keeps the written spec of a seeded run byte-identical across reruns, so diffs of `spec.toml` show only real changes.
- The report's `spec` gets the same description as the written file, also when there is no `--out`.
- Existing false claims inside prose are not rewritten. No code can tell a claim from concept prose reliably, and ADR-0007 rules out one-off migration shims. After this change the first line of the next `optimize --out` states the truth; the owner's deadeye files get a one-time manual fix (spec 06, listed under Out of scope).

### Status line

`src/optimizer/run_status.rs` (new, L3):

```rust
const STATUS_PREFIXES: [&str; 2] = ["poe2lab optimize (", "poe2lab solve-tree ("];
const MAX_LISTED_ERRORS: usize = 4;

pub(super) fn run_status_line(run: &ProvenanceRun) -> String;
pub(super) fn description_with_status(previous: Option<&str>, status: &str) -> String;
```

`run_status_line` builds `poe2lab <tool> (<milestone> <profile>, seed <seed>[, noise <noise>]): <verdict>`, where `<tool>` is `optimize` or `solve-tree` and `noise` appears only when `exploration_noise > 0`:

| Case | Verdict text |
|---|---|
| `audit` is `None` (solve-tree) | `not audited; run poe2lab audit.` |
| `passed` | `PASS. FullDPS <full_dps>, TotalEHP <total_ehp>, <points>/<points_cap> points.` |
| audit failed | `FAIL, Pass <p> <CODE>[ x<count>]; ... . FullDPS ..., TotalEHP ..., <points>/<points_cap> points.` |
| audit passed, clear floor missed | `FAIL, clear DPS <clear_dps> below floor <clear_dps_floor>. FullDPS ...` |
| both failed | the error list, then `; clear DPS <clear_dps> below floor <clear_dps_floor>`, then the numbers |
| audit failed with no error findings | `FAIL, audit failed. FullDPS ...` |

Numbers are formatted with `{:.0}`. At most `MAX_LISTED_ERRORS` error groups are listed in report order, then `; +<n> more`. Examples from the evidence runs:

```text
poe2lab optimize (act6 balanced, seed 0): FAIL, Pass 3 STARTER_GEAR_RESOURCES_FAILED; Pass 4 BELOW_ELEMENTAL_RESIST_FLOOR x2. FullDPS 5078, TotalEHP 6769, 50/85 points.
poe2lab optimize (act6 balanced, seed 20261212): FAIL, clear DPS 2410 below floor 1000000000. FullDPS 2410, TotalEHP 9014, 46/85 points.
poe2lab optimize (act6 balanced, seed 0): PASS. FullDPS 8267, TotalEHP 7458, 85/85 points.
poe2lab optimize (act6 balanced, seed 7, noise 0.1): PASS. FullDPS 7674, TotalEHP 7252, 85/85 points.
poe2lab solve-tree (act6 balanced, seed 0): not audited; run poe2lab audit.
```

`description_with_status` splits `previous` on `\n`, drops every line whose trimmed text starts with one of `STATUS_PREFIXES`, trims trailing blank lines, and returns `status` alone when nothing is left, otherwise `status + "\n" + rest`.

The deadeye 50-point run would then write:

```toml
description = """
poe2lab optimize (act6 balanced, seed 0): FAIL, Pass 3 STARTER_GEAR_RESOURCES_FAILED; Pass 4 BELOW_ELEMENTAL_RESIST_FLOOR x2. FullDPS 5078, TotalEHP 6769, 50/85 points.
Act 1-6 (Pre-Maps) Deadeye Poisonburst Arrow — 100% PoB2-verified, all 6 balanced guardrails passing"""
```

The old prose line stays until someone edits it, which is why the owner's files need the one-time fix.

### Wiring

- `src/optimizer/pipeline.rs`: after spec 03 builds the run record with `audit = Some(RunAudit::from_final(&audit_outcome))` and before `write_optional_outputs`, set `current_spec.meta.description = Some(description_with_status(current_spec.meta.description.as_deref(), &run_status_line(&run)))`. Build the provenance from the same `current_spec` afterwards or before; it does not read the description.
- `src/optimizer/solve.rs`: the same before its write (`:85`), with the solve-tree run record (`audit: None`), applied to the spec it writes and returns.
- `src/optimizer/mod.rs`: `mod run_status;` (no re-export; the test goes through `optimize_spec_with_supervisor`).

### Edge cases

- Input from PoB2 XML or a share code with no description: the description becomes the status line alone.
- A description that is only an old status line: it is replaced, not stacked.
- `--allow-unverified` runs fail Pass 1; the line lists the Pass 1 codes like any other errors.
- Aborted runs write nothing, as today.
- `live.toml` created later from the plan inherits the status line, which then describes the plan, not the live tree; the line names `optimize` and its milestone, so it reads as a statement about the plan run. Changing live init is out of scope.

## Out of scope

- Rewriting existing descriptions or character `notes`. The one-time fix for the owner, done in spec 06 on the live files (never by code): remove "100% PoB2-verified, all 6 balanced guardrails passing" from `builds/deadeye-dogfood/spec.toml:9` and `live.toml:10`, and "(all 6 balanced guardrails passing)" from `character.toml:19`; then re-export the act2 to act6 `.build` files and reinstall them so the game shows the corrected text.
- Any status in `char new` or the UI.
- Removing `meta.author = "poe2lab"`, the `char new` default (`src/character/store.rs:490`).

## Build steps

1. `src/optimizer/run_status.rs`: the two functions and constants above; no comments (ADR-0005).
2. `src/optimizer/mod.rs`: mount it.
3. `src/optimizer/pipeline.rs` and `src/optimizer/solve.rs`: set the description before writing.
4. Add the behavioral test; watch it fail on the unchanged code, then pass.
5. `scripts/strip-comments.py check HEAD`, `make tighten-ratchets`, gates.

## Verification

### Behavioral test

Add `test_optimize_out_description_states_failed_run_and_replaces_old_status` to `tests/milestone5_tests.rs`:

1. `let mut base = clean_act6_warrior_required_only_spec(); base.objective.clear_dps_floor = 1e9; base.meta.description = Some("poe2lab optimize (act6 balanced, seed 1): PASS. FullDPS 1, TotalEHP 1, 46/85 points.\nWarrior mace and shield test plan".to_string());`
2. Use the `OptimizeOptions` of `test_optimize_end_to_end_seeded_reproducible_full_audit_and_beats_backbone` (`:57-68`) plus `out_spec_path: Some(dir.path().join("plan.toml"))` in a `tempdir()`, and run `optimize_spec_with_supervisor` once.
3. Assert `!report.passed && report.audit_passed` (measured: audit passes, clear DPS 2410.1 misses the floor).
4. Load `plan.toml` with `BuildSpec::from_file`. Its description has exactly two lines: the first starts with `poe2lab optimize (act6 balanced, seed 20261212): FAIL, clear DPS ` and contains `below floor 1000000000`; the second is `Warrior mace and shield test plan`. The description does not contain `PASS`. `report.spec.meta.description` equals the written one.

Wrong implementations this catches: copying the description unchanged (today's behavior; the first line is the old PASS line); deriving the verdict from `audit_passed` (the line says PASS); appending without removing the old generated line (three lines, and `PASS` remains); replacing the whole description (one line, prose lost); writing the line only to the file and not to the report spec.

### End-to-end check

```bash
mkdir -p /tmp/p05 && cp builds/deadeye-dogfood/spec.toml /tmp/p05/deadeye.toml
target/release/poe2lab optimize /tmp/p05/deadeye.toml --max-main-points 50 --json --out /tmp/p05/fail.toml > /tmp/p05/fail.json
grep -n -A2 description /tmp/p05/fail.toml
target/release/poe2lab optimize /tmp/p05/fail.toml --json --out /tmp/p05/full.toml > /tmp/p05/full.json
grep -n -A2 description /tmp/p05/full.toml
target/release/poe2lab export /tmp/p05/full.toml --milestone act6 --out /tmp/p05/export --json > /tmp/p05/export.json
grep -m1 description /tmp/p05/export/*.build
```

Expected, if the deadeye plan is still the one at `c75038b` (spec 06 may have rewritten it; then check shapes only): `fail.toml` starts its description with the FAIL line shown above (Pass 3 STARTER_GEAR_RESOURCES_FAILED; Pass 4 BELOW_ELEMENTAL_RESIST_FLOOR x2; about 5078 and 6769; 50/85). `full.toml` starts with a single `poe2lab optimize (act6 balanced, seed 0): PASS. FullDPS ...` line and the FAIL line is gone (the numbers for this input are unverified; the original plan gave 8267 and 7458 at `c75038b`); the prose line is still second. The exported `.build` `description` starts with the same PASS line. Always pass `--out` to `export`: without it the files go to `builds/<slug>/export/`, the owner's directory. Never pass `--install`.

### Gates

`make check`, `make check-full`, `make promises`. No `web/` change.

## Done when

- [ ] `optimize --out` and `solve-tree --out` (CLI and MCP) write a description whose first line is the generated status for that run, and the report's `spec` matches.
- [ ] A failed run's written spec never shows PASS in its generated line, and earlier generated lines do not stack.
- [ ] `test_optimize_out_description_states_failed_run_and_replaces_old_status` failed before the change and passes after it.
- [ ] `make check`, `make check-full` and `make promises` pass; no ratchet went up.
- [ ] This spec file is deleted in the commit that lands the test (ADR-0001).

## Open questions

- Keep the input prose below the status line, or replace the whole description with the status line? Recommended: keep it. Concept prose such as the sorceress line is useful in game and to an LLM, and the status line comes first. The cost is that an old false claim in prose survives until someone edits it once.
- Should `optimize` refuse to write `--out` when the run fails? Recommended: no. A failing plan is still the best the optimizer found and spec 06 needs it as a starting point; the status line and the report already say it failed.
- Should the live init copy strip the status line from `live.toml`? Recommended: not now. Live init is UI code with uncommitted work in progress; revisit if the line confuses the live sheet.
