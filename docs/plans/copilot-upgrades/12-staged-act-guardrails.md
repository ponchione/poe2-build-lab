# 12 Report guardrails at every staged act

- Status: proposed, not started. Line references are at `60d5498`. Specs 03, 04, 05 and 11 move lines in `src/optimizer/pipeline.rs`, `src/optimizer/types.rs` and `src/optimizer/finalize.rs`; re-check every reference before editing. Measurements used `target/release/poe2lab` built 06:15 ET on 2026-12-20 (after `c75038b`).
- Depends on: 03 (`ProvenanceRun`, `RunAuditError`, `RunAudit::from_final`, the run record built in `pipeline.rs`), 04 (Stage 4b runs before this stage and adds `attr_prune_ms`), 05 (`run_status_line` in `src/optimizer/run_status.rs`) and 11 (edits the same `pipeline.rs` lines; the deadeye act-1 numbers below assume it), all landed.
- Files touched: `src/optimizer/staged_audit.rs` (new), `src/optimizer/mod.rs`, `src/optimizer/types.rs`, `src/optimizer/pipeline.rs`, `src/optimizer/finalize.rs` (one shared constant), `src/optimizer/provenance.rs`, `src/optimizer/run_status.rs`, `tests/milestone5_tests.rs`, and `src/optimizer/headline.rs` only if spec 13 has landed.
- Parallel with: 01, 02, 07, 08, 09. Build after 11. Build before 06 if possible: 06's "Acts 2-6 passing audit" column can then come from `staged_audits` instead of four `audit` calls per candidate.

## Goal

Every `optimize` run audits the tree the player will follow at each earlier milestone (act1 up to the milestone before the target), and the JSON report, the provenance sidecar, the plan's status line and the CLI notes say which of them pass and which checks fail. The optimizer's tree choice does not change: the measurements below show that tree order cannot fix 12 of the 15 failing earlier-act results, and the other 3 need different attribute choices, not a different order. The right scope for this spec is to report per-act results.

## Evidence

Measured on copies under `/tmp/spec11/` (never on `builds/`), each staged tree derived from the plan with no sibling override file, while the foreman built other specs.

```bash
B=target/release/poe2lab; W=/tmp/spec11
cp builds/deadeye-dogfood/spec.toml $W/plan.toml
$B optimize $W/plan.toml --json --out $W/s0.toml > $W/s0.json
$B optimize $W/plan.toml --seed 3 --exploration-noise 0.1 --json --out $W/s3.toml > $W/s3.json
$B optimize $W/plan.toml --seed 5 --exploration-noise 0.1 --json --out $W/s5.toml > $W/s5.json
for f in plan s0 s3 s5; do for a in act1 act2 act3 act4 act5 act6; do $B audit $W/$f.toml --milestone $a --json > $W/aud_${f}_$a.json; done; done
$B export $W/s3.toml --out $W/exp_s3 --json
```

### Which acts pass

All four plans have 19/39/51/68/79/85 points at act1 to act6. "Spirit" is Pass 5 `NEGATIVE_SPIRIT` (Spirit 30, 90 reserved). "Mana" is Pass 5 `INSUFFICIENT_MANA_SUSTAIN` (11.3/s cost against 4.7 to 5.1/s). At a derived act the act's gear is the generated starter gear, so every Pass 4 and Pass 5 error also appears wrapped as Pass 3 `STARTER_GEAR_SURVIVABILITY_FAILED` or `STARTER_GEAR_RESOURCES_FAILED`.

| Plan (act-6 FullDPS / TotalEHP) | act1 | act2 | act3 | act4 | act5 | act6 (target) |
|---|---|---|---|---|---|---|
| current plan (10701 / 7044) | Spirit, mana | Spirit; Dex 55 of 57 | Dex 60 of 70 (attributes only) | resists 22/27/27 of 50; Fire max hit 2638 of 2800; Dex 60 of 92 | pass | Cold 60, Lightning 63 of 70 |
| seed 0 (8267 / 7458) | Spirit, mana; Str 12 of 17 (flip) | Spirit; Dex 55 of 57 | pass | resists 22/30/22; 2 max hits; Dex 75 of 92 | pass | pass |
| seed 3, noise 0.1 (10593 / 8058) | Spirit, mana; Int 12 of 17 (flip) | Spirit; Dex 45 of 57 | Dex 65 of 70 (attributes only) | resists 22/27/27; 3 max hits; Dex 65 of 92 | Int 42 of 52 (attributes only) | pass |
| seed 5, noise 0.1 (9679 / 8532) | Spirit, mana; Str and Int 12 of 17 (flips) | Spirit | pass | resists 22/35/30 of 50; Fire max hit 2531 of 2800; Dex 80 of 92 | pass | pass |

Resists are Fire/Cold/Lightning. The requirements come from Attrition (Str 17) and the starter Marabout Garb (Int 17) at act1, Poisonburst Arrow at gem level 9 (Dex 57) and 13 (Dex 92), the starter Zealot Bow (Dex 70) at act3 and the starter Hatungo Garb (Int 52) at act5. The brief's numbers hold: the current plan passes only act5, seed 3 only act6, seed 5 act3, act5 and act6. Seed 0, not in the brief, passes act3, act5 and act6. The act-1 "(flip)" errors come from the optimizer changing live attribute nodes; spec 11 removes them (re-audited seed 3 with 10909 back on Int: act1 keeps only Spirit and mana).

The warrior test spec (`clean_act6_warrior_required_only_spec()` with the `milestone5_tests` options, written to TOML; optimize 4.8 s, FullDPS 2410.1, TotalEHP 9014.0) passes act1, act2, act3 and act5 and fails act4 on Fire resistance 45% of 50% (Pass 3 `STARTER_GEAR_SURVIVABILITY_FAILED`, Pass 4 `BELOW_ELEMENTAL_RESIST_FLOOR`), with 19/39/46/46/46 points of caps 19/39/51/68/79.

### What tree order can fix, per pass

- Pass 5 `NEGATIVE_SPIRIT`, act1 and act2, all four plans: not the tree. Every derived act keeps Wind Dancer, Herald of Plague and Attrition (90 Spirit reserved). Spirit is 30 until the Spirit Draught quest passives arrive in the act-3 tree, then 100. The cause is the derived skill set (`src/guardrails/milestone_prefix.rs:237-285` caps gem levels and supports but keeps every Spirit skill).
- Pass 5 `INSUFFICIENT_MANA_SUSTAIN`, act1, all four: not fixable by order. The act-1 tree is exactly the 19 `tree.required` nodes (cap 19), so no order changes it.
- Pass 4 `BELOW_ELEMENTAL_RESIST_FLOOR` and `BELOW_ELEM_MAX_HIT_FLOOR`, act4, all four: not fixable by order. Shortfalls are Fire 28, Cold 15 to 23 and Lightning 20 to 28 points. The final trees hold 0 Fire resistance at all, and only 0 to 11 Cold and 0 to 16 Lightning beyond the act-4 prefix (summed from `data/poe2.db` stat lines of the exported act trees). The cause is the act-4 gear: the generated helmet, body, gloves and boots carry "17% increased Energy Shield Recharge Rate" where the act-3 pieces carry +18% resistance, because the deadeye's `starter_gear.priorities` ranks "maximum energy shield" above "elemental resistances" and that mapping includes `EnergyShieldRegeneration` (`profiles/starter_gear.toml:141-150`). On the current plan the act-3 audit shows resistances of 45/50/68 and the act-4 audit 22/27/27, with the same 3 affixes per item (`profiles/starter_gear.toml:48-56`) while the floor rises from 35% to 50% (`profiles/guardrails.toml:72`, `:86`). Whether any act-4 tree could close it is unverified; the tree has few player Fire resistance passives (+5% small nodes, Volcanic Skin +20%, Tempered Chalice and Redblade Discipline +8%).
- Pass 4 at act6, current plan only: the target; spec 06 re-optimizes it.
- Pass 5 attribute requirements at act1 (seeds 0, 3, 5): caused by flipped live nodes; spec 11 fixes them.
- Pass 5 attribute requirements at act2 to act5: order can cover at most the attribute the final tree still holds beyond the act's prefix (+5 per planned attribute node with that choice plus attribute lines on planned nodes). That ignores point cost and connectivity, so "maybe" is an upper bound.

| Plan, act | Short | Left beyond the prefix | Order could cover |
|---|---|---|---|
| current plan act2 Dex | 2 | 25 | maybe, act still fails Spirit |
| current plan act3 Dex | 10 | 20 | maybe |
| current plan act4 Dex | 32 | 20 | no |
| seed 0 act2 Dex | 2 | 25 | maybe, act still fails Spirit |
| seed 0 act4 Dex | 17 | 5 | no |
| seed 3 act2 Dex | 12 | 40 | maybe, act still fails Spirit |
| seed 3 act3 Dex | 5 | 20 | maybe |
| seed 3 act4 Dex | 27 | 20 | no |
| seed 3 act5 Int | 10 | 15 (Lucidity, +15 Int, sits in the act-6 tree) | maybe |
| seed 5 act4 Dex | 12 | 0 | no |

So 12 of the 15 failing earlier-act results (every act1, act2 and act4 result) have a cause no tree order removes, and the 3 attribute-only failures (current plan act3, seed 3 act3 and act5) are the only ones the tree could fix.

Attribute choices fix those 3 without touching the order. Seed 3 with 10909 back on Int, 61312 moved from Int to Str (spec 11's effect), and three more choices changed (12253 Str to Dex, 15775 and 722 Str to Int, all non-required nodes that enter the tree at act3 and act5): act3 and act5 pass, act6 still passes with FullDPS 10593.05 (unchanged) and TotalEHP 7948.40 (−1.36%); act2 and act4 still fail for the reasons above. The current plan's act3 has a Str surplus of 45 (82 of 37), so two Str-to-Dex changes would close its Dex 10 (arithmetic, unverified).

### Cost

- Sequential CLI `audit --milestone actN` on seed 5 under load 15: 1.01 to 1.16 s for act1 to act5 and 1.36 s for act6. The in-process act-6 final audit took 285 to 779 ms in the three optimize runs (`timings_ms.final_audit_ms`), so process start, workspace load and worker boot are about 0.6 to 1.0 s of each CLI call. Estimate: 0.3 to 0.6 s per staged act in process, +1.5 to 3 s for the 5 acts of a deadeye run, 5 to 12% of its 26 to 36 s. Unverified in process; the build records `staged_audits_ms`.
- Per-act re-optimization would run a greedy fill per act. Greedy took 22.0 to 32.9 s per 85-point run, so this at least doubles the runtime (estimate, not measured), and each act's tree must also stay a subset of the next act's tree.
- A guardrail-aware order needs PoB evaluations of candidate prefixes against each act's starter gear, at least one staged-audit cost per candidate order, for at most the 3 attribute-only acts above, which attribute choices fix more simply.

## Current behavior

- Milestones and caps: `profiles/milestones.toml:22-106` (act1 level 16 to act6 level 62; points = level − 1 + quest weapon-set points: 19/39/51/68/79/85). Floors per act: `profiles/guardrails.toml:42-120` (elemental resistance minimum 0/20/35/50/60/70%).
- Staged trees are derived, not stored. `derive_milestone_variant` (`src/guardrails/milestone_staging.rs:85-92`, body `:136-247`) merges a sibling `spec.<milestone>.toml` when one exists next to the given path, else calls `build_derived_prefix_spec_with_options` (`src/guardrails/milestone_prefix.rs:45-323`): ascendancy prefix (`:84-99`), main Set-0 prefix (`select_main_set0_prefix`, `src/guardrails/milestone_tree.rs:232-278`, which follows `tree.allocation_order` and then BFS), weapon-set prefixes (`:140-172`), quest passives up to the act (`:174-193`), gem levels and support counts capped (`:237-285`), and every item replaced by `generate_starter_build` for that milestone (`:287-310`). Allocated nodes keep their attribute choices (`:209-219`).
- The order comes from `finalize_allocation_order` (`src/optimizer/helpers.rs:262-290`, called at `src/optimizer/stages.rs:364-371`), which calls `build_leveling_allocation_order` (`src/optimizer/allocation_order.rs:17-129`): it keeps the input's order for pinned nodes, then repeatedly takes the cheapest landmark by `steps * 2 + attribute nodes + penalty` (`:373-450`, key at `:393-400`), with greedy's pick order only as a late tie-break (`pref`). It never evaluates guardrails.
- `audit --milestone actN` on a spec whose `meta.milestone` is later derives the variant inside `audit_spec_with_eval_and_context` (`src/guardrails/mod.rs:226-252`), with sibling overrides only when the source path is a file.
- `optimize` audits only the target: `run_final_audit_stage` (`src/optimizer/finalize.rs:57-253`, called at `src/optimizer/pipeline.rs:137-161`). `OptimizeReport` (`src/optimizer/types.rs:310-354`) has no per-act result, and `passed` describes the target only. `export` stages act1 up to the target (`resolve_milestones_to_stage`, `src/export/staging.rs:49-87`) but never audits them.
- `starter_failed_on_attributes_only` (`src/optimizer/finalize.rs:297-313`) already names the two attribute codes, `UNMET_ATTRIBUTE_REQUIREMENT` and `POB_REQUIREMENT_WARNING`, as literals.
- `src/cli/optimize.rs` is at its 802-line ratchet; its pretty printer prints every `notes` entry (`:661-663`).

## Design

### Decisions

- Report only. No change to which nodes optimize picks, their order or their attribute choices. Evidence: tree order removes none of the 12 non-attribute failures, and the 3 attribute-only failures are fixed by attribute choices (measured on seed 3), which is a separate change (see Open questions).
- Audit exactly what `poe2lab audit <plan> --milestone <m>` reports for a copy of the plan with no sibling override: derive with `derive_milestone_variant(spec, None, ...)` and audit the derived spec at that milestone. The player follows that cut of the plan. A sibling override file (the owner's `spec.act1.toml`) is hand-maintained and not the optimizer's output; when one exists next to the input, a note says so.
- Which milestones: every canonical milestone before the target (`CANONICAL_MILESTONES[..index(target)]`) that `profiles/milestones.toml` defines. Act-6 target: act1 to act5. Endgame target: act1 to early-maps.
- Where: right after the final audit, on the final spec, before spec 03's run record, spec 05's status line and the write. `optimize` only: `solve-tree` audits nothing today.
- `passed` keeps meaning the target. Spec 06 already treats acts 2 to 5 as reported, not gated, and every deadeye plan fails act1, act2 and act4 for reasons the tree does not control.
- Visibility: `staged_audits` in `OptimizeReport`, `run.staged` in the provenance sidecar, one clause on spec 05's status line (so the spec and the in-game `.build` guides say it), and the same clause as a note (the CLI pretty printer prints notes, so `src/cli/optimize.rs` needs no change).
- Each staged result carries `attribute_only`: the act fails and every error is an attribute requirement. Those are the failures a later attribute-choice change can fix; the status line marks them.
- A derive or audit error aborts the run with context, like every other stage. Illegal staged trees are not errors: the audit returns its early-exit report with Pass 0 findings, which is reported as a failing act.

### Types

`src/optimizer/staged_audit.rs` (new, L3, under 450 lines):

```rust
pub(super) const ATTRIBUTE_REQUIREMENT_CODES: [&str; 2] = ["UNMET_ATTRIBUTE_REQUIREMENT", "POB_REQUIREMENT_WARNING"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StagedAudit {
    pub milestone: String,
    pub level: u8,
    pub points: u32,
    pub points_cap: u32,
    pub passed: bool,
    pub attribute_only: bool,
    pub full_dps: f64,
    pub total_ehp: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<RunAuditError>,
}

pub(super) struct StagedAuditParams<'a> {
    pub res: AuditResources<'a>,
    pub source: &'a str,
    pub input_format: InputFormat,
    pub profile: &'a str,
    pub target_milestone: &'a str,
    pub strict_ws_pool: bool,
    pub upstream: &'a UpstreamPins,
}

pub(super) fn audit_staged_milestones(
    sup: &mut PobSupervisor,
    p: &StagedAuditParams<'_>,
    spec: &BuildSpec,
    notes: &mut Vec<String>,
) -> Result<Vec<StagedAudit>>;

pub(super) fn staged_status_clause(staged: &[StagedAudit]) -> Option<String>;

impl StagedAudit {
    pub(super) fn from_report(milestone: &str, level: u8, report: &AuditReport) -> Self;
}
```

- `audit_staged_milestones`: return an empty list when `canonical_milestone_index(p.target_milestone)` is `None` or 0. For each `name` in `CANONICAL_MILESTONES[..target_index]` with `p.res.milestones.milestones.contains_key(name)`, in order: build `MilestoneStageContext::full(p.res.milestones.get(name)?, p.res.guardrails.get(p.profile)?, p.res.starter_profiles, p.res.graph, None, p.res.db, p.strict_ws_pool)`; `let staged = derive_milestone_variant(spec, None, &ctx, index).with_context(|| format!("staged audit: failed to derive {name}"))?;`; audit `staged.spec` with `audit_spec_with_eval_and_context(sup, p.res, p.source.to_string(), p.input_format, &staged.spec, &AuditOptions { profile: Some(p.profile.to_string()), milestone: Some(name.to_string()), strict_ws_pool: p.strict_ws_pool, skip_starter_gear: false }, AuditContext { upstream: Some(p.upstream), export_index: None, skip_milestone_db_verify: true })`, take `.report`, and push `StagedAudit::from_report(name, staged.level, &report)`. The derived spec has `meta.milestone == name`, so the audit does not derive again. When `Path::new(p.source).is_file()` and `has_sibling_milestone_override(Path::new(p.source), name)`, push the note `format!("staged audit of {name} uses the tree cut from this plan; the sibling override for {name} next to {} replaces it in export and the UI", p.source)`. All imports come from `crate::guardrails` (`src/guardrails/mod.rs:35-39`, `:70`), `crate::buildspec` and `crate::eval`.
- `from_report`: `points` and `points_cap` from `report.tree_legality.budget.total_points_used` and `total_points_cap`; `full_dps` and `total_ehp` from `report.headline_metrics` rounded to 1 decimal (0.0 when absent, as in an early-exit report); `errors` from spec 03's grouping (below); `attribute_only` is true when `!report.passed`, every error finding's code is in `ATTRIBUTE_REQUIREMENT_CODES` or is `STARTER_GEAR_RESOURCES_FAILED`, and every error finding in `report.pass3_starter_gear.resources.findings` (when present) has a code in `ATTRIBUTE_REQUIREMENT_CODES`. On the measured plans this is true exactly for current plan act3 and seed 3 act3 and act5.
- `staged_status_clause`: `None` for an empty list. Otherwise list passing milestones and failing milestones in order, a failing one written `act3 (attributes only)` when `attribute_only`, and return one of `Earlier milestones: <passing> pass; <failing> fail.`, `Earlier milestones: <passing> pass.` or `Earlier milestones: <failing> fail.`, names joined with `, `.

`src/optimizer/finalize.rs`: replace the two literals in `starter_failed_on_attributes_only` (`:310`) with `ATTRIBUTE_REQUIREMENT_CODES.contains(&f.code.as_str())`, so the attribute codes live in one place.

### Changes to specs 03 and 05 code

- `src/optimizer/provenance.rs`: extract the grouping inside `RunAudit::from_final` (error findings grouped by `(pass, code)` in report order) into `pub(super) fn group_error_findings(findings: &[AuditFinding]) -> Vec<RunAuditError>` and use it in both `from_final` and `StagedAudit::from_report`. `ProvenanceRun` gains `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub staged: Vec<StagedAudit>`. Five acts add about 0.8 KB to the sidecar, inside spec 03's 16 KB budget.
- `src/optimizer/run_status.rs`: `run_status_line` appends `" "` plus `staged_status_clause(&run.staged)` when it is `Some`. Spec 05's verdict text stays first and unchanged. Spec 05's test asserts that a failed run's description does not contain `PASS`; the clause writes `pass` and `fail` in lower case, so keep it that way.

Status line for seed 3 after spec 11, expected: `poe2lab optimize (act6 balanced, seed 3, noise 0.1): PASS. FullDPS 10593, TotalEHP 8058, 85/85 points. Earlier milestones: act1, act2, act3 (attributes only), act4, act5 (attributes only) fail.` For the warrior test run: `... PASS. FullDPS 2410, TotalEHP 9014, 46/85 points. Earlier milestones: act1, act2, act3, act5 pass; act4 fail.`

### Report and pipeline wiring

- `src/optimizer/types.rs`: `PipelineTimingsMs` (`:59-70`) gains `pub staged_audits_ms: u64` after `final_audit_ms`. `OptimizeReport` gains `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub staged_audits: Vec<StagedAudit>` right after `final_audit` (`:344`). The aborted report (`src/optimizer/pipeline.rs:49-76`) sets it to `Vec::new()`.
- `src/optimizer/pipeline.rs`: after `current_spec = audit_outcome.spec;` (`:162`) and before spec 03 builds the run record, time and call `audit_staged_milestones(sup, &StagedAuditParams { res, source: &source, input_format, profile: &completed.header.effective_profile_name, target_milestone: &completed.header.effective_milestone, strict_ws_pool: opts.strict_ws_pool, upstream: &completed.header.upstream }, &current_spec, &mut notes).context("Stage 7b staged milestone audits failed")?`. Push `staged_status_clause(&staged)` to `notes` when it is `Some`. Set `run.staged = staged.clone()` next to `run.audit = Some(RunAudit::from_final(&audit_outcome))`, then let spec 05 build the description from `run`, then write, then put `staged` in the report.
- `src/optimizer/mod.rs`: `mod staged_audit;` and `pub use staged_audit::StagedAudit;` (the test reads the report field; the functions stay `pub(super)`).

### Edge cases

- Target act1: nothing to stage; the field and clause are absent.
- Empty `meta.milestone`: the target resolves to the default (`endgame`, `src/optimizer/helpers.rs:298-309`), so act1 to early-maps are staged.
- Failed target: staged audits still run; visibility matters most then.
- `--allow-unverified` runs: every staged audit fails Pass 1 like the target; reported as is.
- Input from PoB2 XML or a share code: `source` is not a file, so there are no override notes.
- The worker: staged audits load other XML into the PoB2 worker after the final audit. Nothing after them uses the loaded state (provenance, status line and the write are pure).
- Spec 13 (headline output for `optimize` and other tools) builds a slim `optimize` report in `src/optimizer/headline.rs`. If 13 has landed, add `staged_audits` to that headline in this change; it is under 2 KB and is what an LLM acts on. If 13 lands later, it should carry the field.

## Out of scope

- Changing the tree, its order or attribute choices for earlier acts. The attribute-choice change is the follow-up in Open questions.
- The act-4 starter gear priorities and the Spirit skills kept in derived act1 and act2 (follow-ups in Open questions).
- A pass or fail badge per act in the UI act bar (`staged_milestones`, `src/ui/api_overview.rs:212-231`); it can read `run.staged` from the sidecar later.
- `solve-tree`, which has no audit.
- Gating `passed` on the earlier acts.

## Build steps

1. `src/optimizer/provenance.rs`: extract `group_error_findings`; add `ProvenanceRun.staged`.
2. `src/optimizer/staged_audit.rs`: constant, type, the three functions. No comments except doc comments on the public type (ADR-0005). Mount and re-export in `src/optimizer/mod.rs`.
3. `src/optimizer/finalize.rs`: use `ATTRIBUTE_REQUIREMENT_CODES`.
4. `src/optimizer/types.rs`: `staged_audits_ms` and `staged_audits`.
5. Add the behavioral test below; it fails to compile on the unchanged code (no `staged_audits` field), then fails on a stub that returns an empty list.
6. `src/optimizer/pipeline.rs` and `src/optimizer/run_status.rs`: the wiring and the clause. The test passes.
7. `scripts/strip-comments.py check HEAD`, `make tighten-ratchets`, then the gates.

## Verification

### Behavioral test

Add `test_optimize_reports_staged_milestone_audits` to `tests/milestone5_tests.rs`, next to `test_optimize_end_to_end_seeded_reproducible_full_audit_and_beats_backbone` (`:46`).

1. `clean_act6_warrior_required_only_spec()` (`:34-43`), the `OptimizeOptions` of the existing test (`:57-68`: seed 20261212, `max_bundle_cost` 6, `max_candidates_per_step` `Some(36)`, `max_main_points` `Some(46)`, anoint `top_n` 5 with `verify_top_with_tier_c`) plus `out_spec_path: Some(dir.path().join("plan.toml"))` in a `tempdir()`. Run `optimize_spec_with_supervisor` once with the file's `shared_audit_resources` and `common::lock_supervisor()`.
2. Assert `report.passed`, and in `report.staged_audits`: milestones `["act1", "act2", "act3", "act4", "act5"]`, `points` `[19, 39, 46, 46, 46]`, `points_cap` `[19, 39, 51, 68, 79]`, `passed` `[true, true, true, false, true]`. Act4 has `attribute_only == false` and `errors` equal to `[RunAuditError { pass: 3, code: "STARTER_GEAR_SURVIVABILITY_FAILED", count: 1 }, RunAuditError { pass: 4, code: "BELOW_ELEMENTAL_RESIST_FLOOR", count: 1 }]`.
3. For each staged entry, audit `report.spec` with the same locked supervisor: `audit_spec_with_supervisor(&mut sup, res, "<test-spec>".to_string(), InputFormat::BuildSpecToml, &report.spec, &AuditOptions { milestone: Some(name.clone()), ..Default::default() })`. Assert the same `passed`, the same error groups (group the findings by `(pass, code)` in the test) and `full_dps` within 0.05. Do not call `common::audit_spec`: it locks the supervisor again and deadlocks. Imports: `AuditOptions` and `audit_spec_with_supervisor` from `poe2lab::guardrails`, `RunAuditError` and `StagedAudit` from `poe2lab::optimizer` (spec 03 re-exports `RunAuditError`; if it does not, add it to the re-export list in this change).
4. Load `plan.toml` with `BuildSpec::from_file`; the first line of `meta.description` ends with `Earlier milestones: act1, act2, act3, act5 pass; act4 fail.`, and `report.provenance.as_ref().unwrap().run.staged == report.staged_audits`.

Measured with the CLI on the same tree: act1 pass (FullDPS 104.9), act2 pass (490.5), act3 pass (557.0), act4 fail on Fire resistance 45% of 50% (1545.6), act5 pass (3183.4); the target passes with FullDPS 2410.1 and TotalEHP 9014.0 in 4.8 s. Spec 04 leaves this run unchanged (Brutal fails its screen) and spec 11 keeps nothing here (both required nodes are notables), so these values should hold after them; unverified until built.

Wrong implementations this catches: no staged audits (today); auditing the whole target tree at each act's level (act1 and act2 would be illegal, with 46 points against caps of 19 and 39); auditing each act with the target gear instead of the act's generated starter gear (act4 would then pass: the warrior's act-6 gear clears 70% at a −50% penalty, so it clears 50% at −30%; expected, not measured); including the target milestone or starting after act1 (the milestone list differs); grouping errors differently from the audit command (step 3); writing the clause only to the report and not to the spec or sidecar (step 4).

### End-to-end check

```bash
B=target/release/poe2lab; W=/tmp/p12; mkdir -p $W && cp builds/deadeye-dogfood/spec.toml $W/plan.toml
for a in "0 0 s0" "3 0.1 s3" "5 0.1 s5"; do set -- $a; $B optimize $W/plan.toml --seed $1 --exploration-noise $2 --json --out $W/$3.toml > $W/$3.json; done
python3 -c 'import json
for s in ("s0","s3","s5"):
    d=json.load(open(f"/tmp/p12/{s}.json"))
    print(s, d["timings_ms"]["staged_audits_ms"], [(x["milestone"], x["passed"], x["attribute_only"]) for x in d["staged_audits"]])'
for s in s0 s3 s5; do for a in act1 act2 act3 act4 act5; do $B audit $W/$s.toml --milestone $a --json | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["milestone"], d["passed"])'; done; done
grep -m1 -A1 description $W/s3.toml
```

Expected, if `builds/deadeye-dogfood/spec.toml` is still the plan measured above and spec 11 has landed (spec 06 may rewrite the plan, and spec 04's Stage 4b may change the seed 5 tree; then check only that the report matches the CLI audits):

- `staged_audits` lists act1 to act5 with points 19/39/51/68/79, and every `passed` equals the CLI `audit --milestone` result for the written file.
- Seed 0 passes act3 and act5; seed 3 passes none, with `attribute_only` true for act3 and act5; seed 5 passes act3 and act5. Act1 errors are only Pass 3 `STARTER_GEAR_RESOURCES_FAILED` and Pass 5 `NEGATIVE_SPIRIT` and `INSUFFICIENT_MANA_SUSTAIN` in all three.
- `staged_audits_ms` is between 1000 and 5000 on a quiet machine (estimate), and total optimize time rises by at most 15%.
- The `s3.toml` description starts with the seed 3 status line shown in Design.

### Gates

`make check`, `make check-full`, `make promises`. No `web/` change.

## Done when

- [ ] `optimize` reports `staged_audits` for every milestone before the target, matching `audit --milestone` on the written plan, with `staged_audits_ms` timed.
- [ ] The sidecar's `run.staged`, the status line clause and a CLI note carry the same result.
- [ ] `starter_failed_on_attributes_only` uses the shared `ATTRIBUTE_REQUIREMENT_CODES`.
- [ ] `test_optimize_reports_staged_milestone_audits` failed before the change and passes after it.
- [ ] `make check`, `make check-full` and `make promises` pass; no ratchet went up.
- [ ] This spec file is deleted in the commit that lands the test (ADR-0001).

## Open questions

- Should a follow-up spec change attribute choices so earlier acts meet their attribute requirements? Recommended: yes, as a new spec after this one. After the final audit, for each staged act with `attribute_only`, change the fewest non-kept attribute nodes that enter the tree at that act (latest first) from an attribute with surplus at that act and every later act and the target, then re-audit, and keep the change only if the target still passes and no act gains an error. Measured on seed 3: act3 and act5 pass, FullDPS unchanged, TotalEHP −1.36%. It needs its own test scenario; the warrior test spec has no attribute-only act.
- Should the act-4 starter gear stop filling armour suffixes with Energy Shield Recharge Rate? Recommended: yes, as a separate starter-gear change. It causes the act-4 resistance failure on every deadeye plan; drop `EnergyShieldRegeneration` from the "maximum energy shield" priority or rank resistances above it. The warrior also fails act4 Fire by 5% with other priorities, so check the act-4 profile against the 50% floor for every class.
- Should derived act1 and act2 drop Spirit skills that do not fit the Spirit of that act? Recommended: yes, as a separate staging change in `src/guardrails/milestone_prefix.rs`, the way supports are capped today. Every deadeye plan fails act1 and act2 on Spirit only because all three Spirit skills are kept.
- Should a failing earlier act make `passed` false? Recommended: no. The causes above are mostly outside the tree, and spec 06 already treats acts 2 to 5 as reported, not gated.
- Should staged audits use sibling override files like `spec.act1.toml`? Recommended: no. They audit the optimizer's own output; the note points at the override when one exists.
