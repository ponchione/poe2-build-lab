# 17 Compact staged audits in the optimize headline

- Status: proposed, not started. Source references are at `64d8862`; measurements used `target/release/poe2lab` built from `64d8862` on 2026-12-20.
- Depends on: nothing.
- Files touched: `src/optimizer/tree_headline.rs`, `tests/mcp_tests.rs`, this spec, `README.md` in this folder.
- Parallel with: 15, 16, 18, 19, 20. Spec 15 also adds a test to `tests/mcp_tests.rs`; this spec only extends an existing test, so conflicts stay small.

## Goal

The `optimize` headline (MCP default and CLI `--detail headline`) shows each staged act's pass/fail and error codes in under 2 KB, as spec 12 promised. The headline then sits well under the 10,240 B limit in spec 13's test instead of 244 B below it. `detail: "full"` keeps today's full staged audits.

## Evidence

MCP `optimize` on a copy of `tests/fixtures/regress/shadow_infiltrator_endgame.toml`, with the arguments the spec 13 test uses (`seed 7, max_bundle_cost 0, max_candidates 0, max_main_points 14, ws_max_rounds 0, ws_max_branch_size 0, anoint_top 0, skip_anoint, allow_unverified, out`):

- The compact headline is 9,996 B (an earlier audit measured 9,972 B). The test limit is `opt_size < 10240` (`tests/mcp_tests.rs:1854-1858`).
- `staged_audits` is 3,488 B of it: 7 entries (act1 to act6 and early-maps), each with `level`, `points`, `points_cap`, `full_dps`, `total_ehp` and an `errors` array of `{code, count, pass}`. The other large fields are `audit` (4,801 B), `notes` (485 B) and `picks` (299 B).
- The same 7 entries projected to `{milestone, passed, attribute_only only when true, codes}`, with each act's unique error codes in order, come to 1,591 B. That brings the headline to about 8.1 KB.
- One act's entry today, for reference: `{"attribute_only":false,"errors":[{"code":"CORE_MECHANIC_NOT_IN_BUILD","count":1,"pass":1},{"code":"STARTER_GEAR_RESOURCES_FAILED","count":1,"pass":3},{"code":"INSUFFICIENT_MANA_SUSTAIN","count":2,"pass":5}],"full_dps":69.9,"level":16,"milestone":"act1","passed":false,"points":14,"points_cap":19,"total_ehp":1103.5}`.
- The deadeye optimize headline is 5,727 B. Spec 13 measured 3.3 KB before spec 12 added `staged_audits`.

## Current behavior

- `StagedAudit` (`src/optimizer/staged_audit.rs:23-34`) is the full per-act record, built by `StagedAudit::from_report` (`:37`). `OptimizeReport.staged_audits` (`src/optimizer/types.rs:358`) holds them, and `detail: "full"` returns them unchanged.
- `OptimizeHeadlineReport.staged_audits` (`src/optimizer/tree_headline.rs:159`) is a `Vec<StagedAudit>`, filled with `self.staged_audits.clone()` (`:315`). The headline therefore repeats the full form.
- The web UI does not read `staged_audits` (`rg staged_audits web/` finds nothing). The status-line clause and the note from spec 12 are built from the full form and stay as they are.

## Design

- Add a headline-only struct in `src/optimizer/tree_headline.rs`:

  ```rust
  #[derive(Debug, Clone, Serialize)]
  pub struct StagedAuditHeadline {
      pub milestone: String,
      pub passed: bool,
      #[serde(skip_serializing_if = "std::ops::Not::not")]
      pub attribute_only: bool,
      #[serde(skip_serializing_if = "Vec::is_empty")]
      pub codes: Vec<String>,
  }
  ```

  `codes` holds the act's error codes, unique, in the order of `StagedAudit.errors`. If the file already has a serde helper for skipping `false`, use it instead of `std::ops::Not::not`.
- Change `OptimizeHeadlineReport.staged_audits` to `Vec<StagedAuditHeadline>` and project it at `:315`. Keep the field name, so MCP clients and the CLI keep reading `staged_audits`.
- `level`, `points`, `points_cap`, `full_dps`, `total_ehp`, `count` and `pass` leave the headline only. `detail: "full"` and `optimize --json` without `--detail headline` keep them.

A shape keyed by code (each code mapped to the acts that fail it) measured 880 B, but it is harder to read one act at a time. Do not use it.

## Out of scope

- The full report, the provenance sidecar's `run.staged`, the status line and the note.
- The `audit` headline block (4,801 B). It belongs to spec 02's shape.
- The test's 10,240 B limit, which stays as it is.

## Build steps

1. Add `StagedAuditHeadline` and the projection in `src/optimizer/tree_headline.rs`.
2. Extend the test below, watch the new assertions fail on `64d8862`, then pass.
3. Run the end-to-end check below.
4. Delete this spec and move it to "Landed" in the README, in the same commit.

## Verification

- **Test:** extend `mcp_ranking_tree_and_catalogue_tools_default_to_headline` (`tests/mcp_tests.rs:1731`), next to the `opt_size` assertion at `:1854`. Assert:
  - the compact `opt_h["staged_audits"]` is under 2,048 B;
  - every entry has `milestone`, `passed` and, when it failed, a non-empty `codes`, and no entry has `errors`, `full_dps` or `level`;
  - the codes match the failing acts' codes in the full report from the same run. Use the `opt_full_args` call the test already makes (`:1862`).

  It catches two plausible wrong fixes: dropping failing acts' codes to save space, and changing the full report instead of only the headline.
- **End to end:** run the MCP `optimize` call from Evidence on a copy of the shadow fixture. Expect a compact headline of about 8.1 KB, a `staged_audits` block of about 1.6 KB, and `codes` for act2 that list `BELOW_ELEMENTAL_RESIST_FLOOR` and `UNMET_ATTRIBUTE_REQUIREMENT`. Then run `target/release/poe2lab --json optimize <copy of the deadeye plan> --out <tmp>/out.toml --detail headline`. Every failing act must show its codes, and act3's entry must have `attribute_only: true` with only attribute codes.
- **Gates:** `make check`, `make check-full`, `make promises`.

## Done when

- [ ] The headline `staged_audits` is the compact form, and `detail: "full"` is unchanged.
- [ ] The extended test fails on `64d8862` and passes with the change.
- [ ] The shadow parity headline is under 8.5 KB.
- [ ] This spec is deleted and the README lists it under "Landed".

## Open questions

None.
