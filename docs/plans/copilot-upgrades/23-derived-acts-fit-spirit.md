# 23 Derived act plans fit their Spirit budget

- Status: proposed, not started. Source references are at `5effca4`; measurements used `target/release/poe2lab` built from `5effca4` on 2026-12-20.
- Depends on: nothing.
- Files touched: `src/guardrails/` (a new file for the fit, plus `milestone_staging.rs` and `mod.rs`), `src/optimizer/staged_audit.rs`, `src/export/mod.rs` and its callers (`src/mcp/tools.rs`, `src/ui/companion_export.rs`, the CLI export runner), the UI milestone path (`src/ui/api_milestone.rs` and where its overview evaluates), `tests/milestone5_tests.rs`, this spec, `README.md` in this folder.
- Parallel with: 21, 22, 24. Spec 21 also edits `src/guardrails/mod.rs`; rebase the second one onto the first.

## Goal

An act plan derived from the act-6 plan keeps only the Spirit skills that the act's Spirit can pay for, as PoB2 computes it. Today derived act-1 and act-2 plans keep every skill group enabled. On the owner's deadeye plan they reserve 90 Spirit against 30. Both act audits then fail `NEGATIVE_SPIRIT`, and the exported in-game act-1 and act-2 guides tell the owner to run three Spirit skills with Spirit for one.

## Evidence

`optimize` at seed 0 on a copy of `builds/deadeye-dogfood/spec.toml`, written to a scratch `out.toml`, then `target/release/poe2lab --json audit <scratch>/plan.toml --milestone actN` on a copy in a directory with no `spec.act1.toml` next to it. The owner's hand-made `spec.act1.toml` override sets its own skills, and the CLI picks it up when it sits next to the plan.

- The plan has four skill groups: 1 Poisonburst Arrow (main), 2 Wind Dancer, 3 Herald of Plague, 4 Attrition. 2, 3 and 4 each reserve Spirit.
- act1: `NEGATIVE_SPIRIT` "SpiritUnreserved is -60 (total Spirit=30)" and `INSUFFICIENT_MANA_SUSTAIN` (11.3/s against 5.1/s). Pass 3's starter-gear build fails the same way.
- act2: `NEGATIVE_SPIRIT` -60 of 30, plus Dex 50 against 57 (spec 24).
- With groups 3 and 4 disabled on a copy, act1 keeps only the mana failure, which is real, and act2 keeps only the Dex failure. `NEGATIVE_SPIRIT` is gone from both. That leaves Wind Dancer, which is what the owner runs on the live sheet (Spirit 30, 0 free).
- The optimizer's staged audits (spec 12) report the same `NEGATIVE_SPIRIT` for act1 and act2 on this plan.

## Current behavior

- `build_derived_prefix_spec_with_options` (`src/guardrails/milestone_prefix.rs:45`) clones the target spec and, when `derive_skills` is on (`:237-282`), clamps gem levels and supports for the act and drops weapon-set-3 groups. It never disables a group for Spirit. It runs without PoB2.
- `derive_milestone_variant` (`src/guardrails/milestone_staging.rs:85`) uses it for every act that has no override, or whose override lacks skills (`:197-210`, `derive_skills: !override_has_skills`).
- Callers:
  - `src/optimizer/staged_audit.rs:121`: staged audits, with a supervisor.
  - `src/guardrails/mod.rs:230`: `audit --milestone`, with a supervisor.
  - `src/ui/api_milestone.rs:95`: the UI's planned milestone view. The resolver has no supervisor, but the overview evaluates the result with one.
  - `src/export/mod.rs:261`: export, with no supervisor (`ExportResources`, `:112-119`). Export writes the in-game guides.
- `poe2.db` has no Spirit reservation data for gems, so only PoB2 can say what a group reserves.

## Design

- Add `fit_derived_spirit(sup: &mut PobSupervisor, keys: &OutputKeyRegistry, spec: &mut BuildSpec, ms_ctx: …) -> Result<Vec<SpiritFitDrop>>` in a new file under `src/guardrails/`. `SpiritFitDrop` records the group index and its first active gem's name.
- Algorithm:
  1. Load and evaluate `spec` on its primary weapon set. Stop if `SpiritUnreserved >= 0`.
  2. Take the enabled groups, except the main socket group, from the highest index down.
  3. Disable a candidate and re-evaluate. If `SpiritUnreserved` went up, keep it disabled and record a drop; otherwise re-enable it.
  4. Repeat until `SpiritUnreserved >= 0` or no candidate is left. If Spirit is still negative, leave the spec as it is so the audit reports `NEGATIVE_SPIRIT` honestly.

  Highest index first matches how plans list skills (main skill first, then buffs). It costs at most one eval per group.
- Run the fit only on specs whose skills were derived: `MilestoneVariantSource::DerivedPrefix`, and an override that lacks skills. Never touch the target milestone's spec, an override with its own skills, or the live sheet.
- Call it from every consumer of derived variants:
  - Staged audits and `audit --milestone`: before the audit's evaluations. Pass 3's starter-gear build uses the fitted skills.
  - The UI planned milestone view: in the code that evaluates the resolved milestone spec.
  - Export: give `run_export_with_resources` a supervisor. Pass the existing one from MCP and the companion; the CLI export runner starts one as `audit` does. Each exported act guide then carries the fitted skills.
- Report the drops:
  - `StagedAudit` gains `spirit_disabled: Vec<String>` (skill names), full report only. Spec 17's headline stays as it is.
  - `audit --milestone` adds an info finding, for example "Disabled Herald of Plague and Attrition to fit act1 Spirit (30)".
  - The UI milestone view shows the drops as an info line in the planned overlay.

## Out of scope

- Mana sustain and attribute failures at act1 and act2; they are real or covered by specs 21 and 24.
- Choosing which buffs to keep by value. Index order is the rule here; ranking by DPS or EHP is a possible later spec.
- Live sheets and overrides with skills.

## Build steps

1. Add `fit_derived_spirit` and its result type.
2. Call it from the staged audit, `audit --milestone`, the UI milestone evaluation and export, giving export a supervisor.
3. Add the `spirit_disabled` field and the info finding.
4. Add the test below, watch it fail on `5effca4`, then pass.
5. Run the end-to-end check, then `make promises`. If a scenario changes, check that each change is a derived act that no longer over-reserves Spirit, and say so in the commit message.
6. Delete this spec and move it to "Landed" in the README, in the same commit.

## Verification

- **Test:** add `derived_act_plan_disables_spirit_skills_it_cannot_pay_for` to `tests/milestone5_tests.rs`, next to the spec 12 staged-audit test (`:198`). Take a fixture plan whose act-6 skills reserve more Spirit than act1 grants, with a non-main reserving group at the end. One way: add two Spirit buff groups to `clean_act6_warrior_required_only_spec()`. Run `audit_spec_with_supervisor` at `act1` with no override. Assert:
  - no `NEGATIVE_SPIRIT` finding;
  - the info finding names the disabled groups, highest index first;
  - the main socket group is still enabled.

  It catches three plausible wrong fixes: disabling the main group, disabling groups that reserve nothing, and fitting the target milestone too.
- **End to end:** on the scratch seed-0 deadeye plan:
  - `audit --milestone act1` and `act2` report no `NEGATIVE_SPIRIT`, keep Wind Dancer, and name Herald of Plague and Attrition as disabled;
  - `optimize`'s `staged_audits` for act1 and act2 lose `NEGATIVE_SPIRIT`;
  - `export` of the scratch plan writes act1 and act2 guides with groups 3 and 4 disabled, and the act3+ guides follow the Spirit available at those acts.
- **Gates:** `make check`, `make check-full`, `make promises`, and `make ui-smoke` if the UI milestone view changes.

## Done when

- [ ] Derived act plans never reserve more Spirit than PoB2 says they have, unless no non-main group frees any.
- [ ] Staged audits, `audit --milestone`, the UI milestone view and export use the same fit, and report what it disabled.
- [ ] The test fails on `5effca4` and passes with the change.
- [ ] The seed-0 deadeye act1 and act2 audits lose `NEGATIVE_SPIRIT`.
- [ ] This spec is deleted and the README lists it under "Landed".

## Open questions

- Should export refuse to run when no PoB2 worker is available, instead of exporting unfitted guides? Recommended: yes. A guide that asks for more Spirit than the act has is the bug this spec fixes.
