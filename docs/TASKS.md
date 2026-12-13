# poe2-build-lab — Single-Responsibility Task Board

*Companion to [docs/SPEC.md](SPEC.md) · Last updated: 2026-12-12*

Each task below is scoped for **one focused agent session** with explicit file ownership, concrete contracts, and automated verification gates.

---

## How to Launch a Task Agent

Paste this into a fresh agent session (replacing `<TASK_ID>`):

```text
Implement task <TASK_ID> from docs/TASKS.md.
Read AGENTS.md, docs/SPEC.md (sections referenced by <TASK_ID>), and docs/TASKS.md first.
Stay strictly within the task's Owned Files unless explicitly noted.
Verify against ground truth in vendor/ rather than memory.
Run all listed Done-When checks (including `cargo clippy --all-targets -- -D warnings` and `cargo test`) before reporting back, and mark <TASK_ID> as `[x]` in docs/TASKS.md when complete.
```

### Parallelism & Conflict Rules
- **Parallel-safe pairs** have strictly disjoint Owned Files: `(M1.1 || M1.2)`, `(M4.1 || M4.2)`, `(M5.1 || M5.2)`, `(M6.1 || M6.2)`, `(M8 || M9.1)`.
- **Shared files (`Cargo.toml`, `src/lib.rs`, `src/cli/mod.rs`):** Only touch them when explicitly listed in your task's **Owned Files**. For `M1.1 || M1.2`, only `M1.2` touches `Cargo.toml`/`src/lib.rs` (adding `quick-xml`, `flate2`, `base64`), keeping the two tasks strictly disjoint with zero unused-dependency warnings. For `M8 || M9.1`, `M8` owns all Rust files while `M9.1` owns `web/` exclusively; `M9.2` runs after both merge.
- **No modifications inside `vendor/`:** Always keep `git -C vendor/PathOfBuilding-PoE2 status --short` and `git -C vendor/poe2-skilltree-export status --short` empty.

---

## Dependency Overview

```text
M0 (done)
 ├── M1.1 (PoB2 bridge + protocol)  ──┐
 └── M1.2 (BuildSpec + XML + codec) ──┴── M1.3 (eval/regress CLI + parity tests)
                                             └── M2.1 (dump_gamedata + SQLite/FTS5 ingest)
                                                   └── M2.2 (query/node CLI + index tests)
                                                         └── M3.1 (1.0 tree graph + legality + check-tree)
                                                               └── M3.2 (profiles + 6-pass audit + audit CLI)
                                                                     ├── M4.1 (.build exporter + --install)
                                                                     ├── M4.2 (item-eval + death-log co-pilot)
                                                                     ├── M5.1 (Steiner + greedy fill + attr solver) ──┐
                                                                     └── M5.2 (WS split + anoint + supports + sens) ──┴── M5.3 (optimizer CLI + benchmarks)
                                                                                                                            └── M6.2 (poe2lab mcp)
M2.2 ── M6.1 (synergy queries + optional poe.ninja radar)
M4.1 + M5.3 + M6.1 ── M7 (Custom 1.0 build discovery & handoff)
M6.2 ── M8 (Multi-character profiles, snapshots/diff & clipboard watch) ──┐
        M9.1 (Interactive Canvas skill-tree & workbench frontend web/)  ──┴── M9.2 (Local loopback UI server, geometry API, offline HTML & E2E)
```

---

## Milestone 0 — Runtime, Lock, Doctor

- [x] **M0** — Pinned `vendor.lock`, `scripts/sync-upstream.sh`, `scripts/setup-luajit.sh`, Rust scaffold, `lua/pob2_worker.lua` handshake, `poe2lab doctor`, `.build` spike fixtures, and `tests/milestone0_tests.rs`.

---

## Milestone 1 — Bridge, BuildSpec, Eval

### [x] M1.1 — Full PoB2 Worker Protocol & Supervisor
- **Spec refs:** §2.1, §2.2, §2.4, §2.5, §6.2, §8 (Q8)
- **Depends on:** M0
- **Parallel with:** `M1.2`
- **Owned files:**
  - `lua/pob2_worker.lua`
  - `src/pob/mod.rs` (and submodules under `src/pob/`, e.g. `protocol.rs`, `supervisor.rs`)
  - `tests/pob_bridge_tests.rs`
- **Do NOT edit:** `Cargo.toml`, `src/lib.rs`, `src/cli/mod.rs`, `src/buildspec/`
- **Deliverables & Contract:**
  1. Extend `lua/pob2_worker.lua` to support all §6.2 RPC methods:
     - `load { xml: string }` → loads via `loadBuildFromXML`, calls `build.calcsTab:BuildOutput()`, assigns monotonic `state_id`, and returns `{ state_id, applied_state }`.
     - `eval { state_id, weapon_set?: 1|2|3, main_socket_group?: int }` → returns full typed output map (`mainOutput` scalars), `warnings`, and runtime coverage flags (`node.unknown`, `node.extra`, item `modLine.extra`, plus investigate & surface Q8 gem/support line coverage signal if available).
     - `delta { state_id, overrides: [...] }` → evaluates an ordered batch of Tier A overrides via `calcsTab:GetMiscCalculator()` (`addNodes` with per-node `allocMode` set & restored, `removeNodes`, `repSlotName` + `repItem` parsed via `new("Item", raw)`, `toggleFlask`, `toggleCharm`, `weaponSet`, `mainSocketGroup`, `useFullDPS`), returning one result per override in request order.
     - `mutate { state_id, op: ... }` → Tier B in-place mutations (`move_node_weapon_set`, `set_attribute_choice`, `swap_gem`, `set_config`), followed by `BuildOutput()`, returning new `state_id` + `applied_state`.
     - `save_xml { state_id }` → returns `build:SaveDB("poe2lab")`.
     - `shutdown` → clean exit (already implemented in M0).
  2. **Applied-state report (§6.2):** Returned on `load` and `mutate` — reports applied `class_id`, `ascend_id`, `level`, kept passives with `allocMode`, dropped requested passives (detect by comparing requested XML nodes/items/gems vs applied state, or return structured applied lists for Rust validation), attribute choices & unassigned generic attribute nodes, variant choices, gems with `gemData == nil`, unequipped items, non-default config inputs, `build.controls.warnings.lines`, and passive/item coverage flags.
  3. **Rust supervisor (`src/pob/`):** Typed request/response structs (`LoadResult`, `AppliedStateReport`, `EvalOutput`, `DeltaOverride`, `DeltaResult`, `MutateOp`), `PobSupervisor` that manages one persistent `PobWorker`, automatically poisons/kills/restarts and reloads last base XML on Lua errors or timeouts (`WorkerError::Poisoned`), and checks `APPLIED_STATE_MISMATCH`.
- **Done when:**
  - `cargo test --test pob_bridge_tests` verifies: `load` → `eval` → `save_xml`, Tier A `delta` (including weapon-set `addNodes` and `repItem`) matches Tier C `load`, Tier B `mutate` works, silent failure detection catches dropped passives & nil `gemData`, and a forced Lua error poisons + restarts the worker cleanly so the next request succeeds.
  - `cargo clippy --all-targets -- -D warnings` passes; `vendor/` stays clean.

### [x] M1.2 — `BuildSpec` Schema, PoB2 XML Writer, and Share-Code Codec
- **Spec refs:** §2.3, §2.4, §6.3, §6.5
- **Depends on:** M0
- **Parallel with:** `M1.1`
- **Owned files:**
  - `Cargo.toml` / `Cargo.lock` (add `quick-xml`, `flate2`, `base64` — only `M1.2` touches `Cargo.toml` during M1)
  - `src/buildspec/mod.rs` (plus submodules `schema.rs`, `xml.rs`, `share_code.rs`)
  - `src/lib.rs` (add `pub mod buildspec;` only)
  - `tests/buildspec_tests.rs`
- **Do NOT edit:** `lua/`, `src/pob/`, `src/cli/mod.rs`
- **Deliverables & Contract:**
  1. Typed Rust `BuildSpec` structs matching §6.3 TOML/JSON schema (`meta`, `character`, `tree`, `skills`, `items`, `starter_gear`, `objective`, `answers`, `uptime_claims`), loadable from `.toml` or `.json` plus optional milestone override merging (`spec.<milestone>.toml`).
  2. Minimal `MilestoneContext` struct (matching §6.5 table defaults: `act1`, `act3`, `act6`, `early-maps`, `endgame`) so XML rendering always sets explicit `resistancePenalty`, quest reward flags, and `enemyIsBoss` instead of relying on PoB2 defaults.
  3. **PoB2 XML writer (`buildspec_to_xml`):** Renders `<PathOfBuilding2>` XML using `quick-xml`, matching `build:SaveDB()` conventions verified in `vendor/PathOfBuilding-PoE2`:
     - `<Build level="..." className="..." ascendClassName="..." targetVersion="0_1" ...>`
     - `<Tree><Spec treeVersion="1_0" classInternalId="..." ascendancyInternalId="..." nodes="...">` with `<WeaponSet1/2/3 nodes="..."/>`, `<Overrides><AttributeOverride strNodes="..." dexNodes="..." intNodes="..."/>` (all 3 attributes always present), and `<VariantOverride nodeId="..." effectId="..."/>` plus jewel `<Sockets><Socket nodeId="..." itemId="..."/>`.
     - `<Skills><SkillSet><Skill enabled="true" set1/set2/set3="..." includeInFullDPS="..."><Gem gemId="..." level="..." quality="..." enabled="true"/>`.
     - `<Items><Item id="...">raw</Item><ItemSet><Slot name="..." itemId="..."/>`.
     - `<Config><ConfigSet><Input .../>`.
  4. **PoB2 XML parser (`xml_to_buildspec`):** Parses `<PathOfBuilding2>` XML back into `BuildSpec` so round-trip tests work cleanly.
  5. **Share-code codec (`encode_share_code` / `decode_share_code`):** XML → zlib deflate (`flate2::write::ZlibEncoder`) → base64url (`+`→`-`, `/`→`_`), matching `ImportTab.lua:136`.
- **Done when:**
  - `cargo test --test buildspec_tests` verifies: TOML/JSON parsing of sample specs (Shadow & Duelist with weapon sets, attribute overrides, skills, items, uptime claims), XML generation contains valid `<PathOfBuilding2>` structure with all required attributes, `BuildSpec → XML → BuildSpec` round-trip preserves tree/weapon sets/attributes/skills/items/config, and `XML → share_code → XML` is byte-identical.
  - `cargo clippy --all-targets -- -D warnings` passes.

### [x] M1.3 — `poe2lab eval`, `poe2lab regress`, Output Keys & Parity Verification
- **Spec refs:** §2.2, §6.1, §6.2, §6.3, §7 (Milestone 1)
- **Depends on:** `M1.1`, `M1.2`
- **Parallel with:** —
- **Owned files:**
  - `src/cli/mod.rs` (and new `src/cli/eval.rs`, `src/cli/regress.rs`)
  - `src/eval.rs` (or `src/regress.rs` in library crate), `src/lib.rs`
  - `tests/fixtures/` (`output_keys.json`, M1 Shadow/Duelist XML & TOML fixtures)
  - `tests/milestone1_tests.rs`
- **Deliverables & Contract:**
  1. `poe2lab eval <spec|xml|code> [--milestone M] [--weapon-set 1|2|3] [--json]` — accepts a `spec.toml`/`.json`, `.xml`, or PoB2 share code; loads into `PobSupervisor`, fails loudly on `APPLIED_STATE_MISMATCH`, and returns structured evaluation + coverage + upstream SHAs from `vendor.lock`.
  2. `poe2lab regress [--update-baseline] [--json]` — evaluates every fixture in `tests/fixtures/regress/` against the pinned worker and diffs key outputs against recorded snapshots (for verifying `vendor.lock` bumps).
  3. Record authoritative `tests/fixtures/output_keys.json` listing exact PoB2 `mainOutput` keys available on real 1.0 fixtures (and document real-fixture timings vs §2.2).
  4. Document answer to **Q8** (gem/support runtime coverage signal) in `docs/SPEC.md` §8 if resolved during M1.
- **Done when:**
  - `cargo test --test milestone1_tests` passes ALL Milestone 1 acceptance criteria in `docs/SPEC.md` §7:
    - **Parity:** Fixtures with embedded `PlayerStat` match to 6 significant figures (or regression snapshot matches).
    - **Round trip:** `BuildSpec → XML → load → save_xml → BuildSpec` is identity on fixtures.
    - **Echo:** Silent PoB2 failures (dropped node, wrong weapon-set path, unknown gem) return `APPLIED_STATE_MISMATCH`.
    - **Determinism:** Fresh worker vs worker after 1,000 evaluations return identical outputs; Tier A equals Tier C across weapon-set candidates.
    - **Recovery:** Forced Lua error poisons and recovers cleanly.
  - `cargo clippy --all-targets -- -D warnings` passes; `vendor/` stays clean.

---

## Milestone 2 — Mechanics Index

### [x] M2.1 — Gamedata Dumper, SQLite+FTS5 Schema, Overlay & `poe2lab ingest`
- **Spec refs:** §2.3, §2.5, §6.9, §7 (Milestone 2)
- **Depends on:** `M1.3`
- **Parallel with:** —
- **Owned files:**
  - `Cargo.toml` (add `rusqlite = { version = "0.32", features = ["bundled"] }` or latest compatible with `rustc 1.100.1`)
  - `lua/dump_gamedata.lua`
  - `overlays/patch_1_0.toml` (starter curated overlay with schema: `source_url`, `verified_on`, entity payload)
  - `src/db/mod.rs`, `src/ingest/mod.rs`
  - `src/lib.rs`, `src/cli/mod.rs` (add `ingest` subcommand)
- **Deliverables & Contract:**
  1. `lua/dump_gamedata.lua` runs inside `.runtime/bin/luajit` (same env as worker, CWD `vendor/PathOfBuilding-PoE2/src`) and dumps PoB2 tables to JSON: `Gems.lua`, `Skills/*.lua`, `Uniques/*.lua`, `Bases/*.lua`, `ModItem.lua` (plus `ModCharm`, `ModFlask`, `ModJewel`, `ModRunes`), `QuestRewards.lua`, `ConfigOptions.lua`, `InventorySlots.lua`, `ModCache.lua` / parse coverage signals.
  2. SQLite+FTS5 DB (`data/poe2.db`) schema per §6.9:
     - `meta(key TEXT PRIMARY KEY, value TEXT)` — stores `vendor.lock` SHAs, overlay SHA256, ingest timestamp.
     - `entities(kind TEXT, id TEXT, name TEXT, scope TEXT, json TEXT, PRIMARY KEY (kind, id, scope))` — one row per gem, support, unique, base, mod, passive, ascendancy, quest_reward, inventory_slot.
     - `passive_edges(from_id INTEGER, to_id INTEGER, PRIMARY KEY (from_id, to_id))` — cleaned symmetric graph from `data.json` (dropping `root`, null-id placeholders, mastery nodes/edges, self-loop 35653).
     - `coverage(kind TEXT, id TEXT, line TEXT, status TEXT)` — `full`, `partial`, or `none`.
     - `search_fts` — FTS5 virtual table over `(kind, id, scope, name, tags, body)`.
  3. Overlay merge rule: overlay entries fill missing upstream entities; whenever an upstream entry exists with the same `(kind, id)`, upstream wins automatically.
  4. `poe2lab ingest [--json]` builds `data/poe2.db` atomically (write to temp file + rename) and reports counts.
- **Done when:**
  - `cargo run -- ingest --json` completes cleanly in <5s and is reproducible from `vendor.lock`.
  - Counts match §2.3: 5,422 real passives, 5,695 edges, 67 `isJewelSocket` nodes, 1,326 notables, 38 keystones, 305 generic attribute nodes, 225 `unlockConstraint` nodes, 27 named ascendancies.
  - `vendor/` stays clean; `cargo clippy --all-targets -- -D warnings` passes.

### [x] M2.2 — `poe2lab query`, `poe2lab node`, and Index Verification Suite
- **Spec refs:** §2.3, §2.5, §6.9, §7 (Milestone 2)
- **Depends on:** `M2.1`
- **Parallel with:** —
- **Owned files:**
  - `src/db/query.rs` (query helpers over `data/poe2.db`)
  - `src/cli/query.rs`, `src/cli/mod.rs` (wire `query` and `node` subcommands)
  - `tests/milestone2_tests.rs`
- **Deliverables & Contract:**
  1. `poe2lab query <text> [--kind gem|support|unique|base|mod|passive|ascendancy] [--scope <class>] [--limit 20] [--json]` — ranked FTS5 lookup returning entity metadata, stat text, and coverage status.
  2. `poe2lab node <id-or-name> [--class <name>] [--json]` — inspects a passive node with class-applied `overridePairs`, neighbors from `passive_edges`, `unlockConstraint`, `anoint` recipe, and coverage lines.
  3. Cross-check test comparing `coverage` table rows in `data/poe2.db` against `pob2_worker.lua` runtime flags (`node.unknown` / `node.extra`) on a sample of main-tree notables, keystones, and Shadow/Duelist ascendancy nodes.
- **Done when:**
  - `cargo test --test milestone2_tests` passes: exact §2.3 counts, coverage agreement with worker runtime flags, Shadow/Duelist `overridePairs` resolution, and fixed FTS5 query assertions.
  - `cargo clippy --all-targets -- -D warnings` passes.

---

## Milestone 3 — Tree Model, Legality, Audit

### [x] M3.1 — 1.0 Passive Tree Graph, 8-Rule Legality Validator & `poe2lab check-tree`
- **Spec refs:** §2.3, §2.4, §6.4, §7 (Milestone 3)
- **Depends on:** `M2.1`
- **Parallel with:** — *(M3.2 depends on M3.1)*
- **Owned files:**
  - `src/tree/mod.rs`, `src/tree/graph.rs`, `src/tree/legality.rs`
  - `src/lib.rs`, `src/cli/tree.rs`, `src/cli/mod.rs` (wire `check-tree`)
  - `tests/tree_legality_tests.rs`
- **Deliverables & Contract:**
  1. `PassiveGraph` loaded from `data.json` (or `poe2.db`): drops `root`, null-id placeholders, mastery nodes/edges, and self-loops; keeps only playable classes with named ascendancies; applies class then ascendancy `overridePairs` as content replacement without changing edges.
  2. `validate_tree(graph, spec, milestone_ctx, engine_grants)` implementing all **8 legality rules** in §6.4:
     1. Connectivity (Set 0 through Set 0; Set *i* through Set 0 ∪ Set *i*; ascendancy from ascendancy start)
     2. Global nodes (keystones, jewel sockets, ascendancy nodes always Set 0)
     3. Point budget (`m + max(w_i) <= (level - 1) + Q + E`, `w_i <= Q + C`, plus `strict_ws_pool` toggle)
     4. Weapon Set 3 legality (requires `AdditionalWeaponSet`, e.g. Master at Arms node 50042)
     5. Ascendancy point budget (`isFree` and multiple-choice options cost 0)
     6. `unlockConstraint` gates (all required nodes allocated)
     7. Choices (generic attribute nodes have 1 choice; variant nodes have valid effect; multiple-choice parent has ≤1 option)
     8. Item-granted (`isBlighted`) nodes never appear in `tree.nodes`
  3. `poe2lab check-tree <spec> [--milestone M] [--json]` returning structured pass/fail with exact violation codes and node IDs.
- **Done when:**
  - `cargo test --test tree_legality_tests` verifies:
    - Graph invariant: exact match with PoB2's `spec.nodes[*].linked` (5,422 nodes, 5,695 edges).
    - Randomized legal tree fuzz test (seeded): every validator-legal tree loads in `pob2_worker` with 0 dropped nodes and 0 point warnings.
    - Every planted fault (disconnected node, wrong weapon-set path, overspend, Set 3 without grant, unassigned attribute node, unmet `unlockConstraint`) is rejected with a specific error code.
    - Shadow and Duelist (including 3-weapon-set Master at Arms) fixture trees pass.
  - `cargo clippy --all-targets -- -D warnings` passes.

### [x] M3.2 — Profiles, 6-Pass Guardrail Audit Engine & `poe2lab audit`
- **Spec refs:** §2.5, §6.5, §6.6, §7 (Milestone 3)
- **Depends on:** `M2.2`, `M3.1`
- **Parallel with:** —
- **Owned files:**
  - `profiles/guardrails.toml` (`balanced`, `relaxed`, `active`)
  - `profiles/milestones.toml` (`act1`, `act3`, `act6`, `early-maps`, `endgame`)
  - `profiles/starter_gear.toml` (deterministic starter-gear templates + fixed benchmark rare jewels for M5)
  - `src/guardrails/mod.rs` (plus per-pass submodules)
  - `src/lib.rs`, `src/cli/audit.rs`, `src/cli/mod.rs` (wire `audit`)
  - `tests/guardrails_tests.rs`
- **Deliverables & Contract:**
  1. Populate `profiles/*.toml` sourcing quest weapon-set points, resistance penalties, and starter-gear mod roll tables from `data/poe2.db` (zero hand-invented PoE 1 numbers).
  2. Implement all **6 guardrail passes** in `src/guardrails/` (with tree legality from `M3.1` as precondition, reading strictly keys verified in `tests/fixtures/output_keys.json`):
     - **Pass 1 — Model coverage:** Flags unparsed/partial lines; marks `engine_unverified` when any `core_mechanics` entity or known limit (e.g. >3 charms) is hit.
     - **Pass 2 — Honest configuration:** Requires `uptime_claims` backed by enabled gem/passive/item for every non-default config/flask/charm toggle; separates low-uptime claims into burst vs headline numbers; lists conditional supports/passives via index.
     - **Pass 3 — Starter-gear gate:** Generates deterministic milestone rares from `starter_gear.toml` + `ModItem.lua` values ordered by `spec.starter_gear.priorities` (keeping ≤1 fully-parsed `build_enabler` unique) and re-evaluates.
     - **Pass 4 — Survivability floors:** Checks resists (`Missing<Type>Resist == 0`), overcaps, per-type max hits, `MaximumHitTaken / EnemyDamage`, recovery, and declared ailment answers. Includes characterization tests confirming PoB2 models key PoE 2 defensive rules (e.g. 2× Chaos damage to ES).
     - **Pass 5 — Dual/multi-weapon-set resources:** Checks `SpiritUnreserved >= 0`, `ManaUnreserved >= 0`, attributes met, mana sustain, and max EHP/PhysMaxHit drop on swap (≤20% in `balanced`) across every weapon set used.
     - **Pass 6 — Playability:** Counts skills by `role` and enforces profile button/loop caps.
  3. `poe2lab audit <spec> [--profile balanced|relaxed|active] [--milestone M] [--json]`.
- **Done when:**
  - `cargo test --test guardrails_tests` passes: characterization tests for engine defensive rules, plus planted-cheat tests proving the audit catches unclaimed config toggles, negative Spirit, unmet attributes, glass cannon below floors, 6-button piano rotation, and a core mechanic on an unparsed line.
  - `cargo clippy --all-targets -- -D warnings` passes.

---

## Milestone 4 — Export and Co-Pilot

### [x] M4.1 — Direct Rust `.build` Serializer, Milestone Staging & `poe2lab export`
- **Spec refs:** §2.6, §6.7, §7 (Milestone 4), §8 (Q1–Q4, Q12)
- **Depends on:** `M3.2`
- **Parallel with:** `M4.2` *(keep CLI registration cleanly isolated in `src/cli/export.rs`)*
- **Owned files:**
  - `src/export/mod.rs` (plus `ggg_build.rs`, `staging.rs`, `install.rs`)
  - `src/cli/export.rs`
  - `tests/export_tests.rs`
  - *(Wire `pub mod export;` in `src/lib.rs` and `Export` variant in `src/cli/mod.rs` — coordinate if running in parallel with M4.2)*
- **Deliverables & Contract:**
  1. Strict `serde` structs for GGG `.build` v1 schema (§2.6: `Build`, `BuildPassive`, `BuildSkill`, `BuildSupport`, `BuildInventorySlot`) — never emits unknown fields.
  2. Serializes `BuildSpec` using `data.json` passive `id` strings, gem `gameId`s, and `Data/InventorySlots.lua` slot mappings; writes attribute/variant/jewel choices into passive `additional_text`; formats item notes with PoE 2 short markup tags (`<b>{…}`, `<i>{…}`, `<rgb(...)>{…}`) with stray braces stripped.
  3. Emits structured warnings (never silent drops) for Meta gems, Weapon Set 3 passives, charms beyond mapped slots, and any ID missing from `poe2.db`.
  4. Writes PoB2 share code + staged `.build` files (one per milestone into `builds/<slug>/export/`, or unified `level_interval` file if Q1 spike confirms support), each with a legal, connected prefix tree.
  5. `poe2lab export <spec> [--out <dir>] [--install] [--create] [--json]` — `--install` resolves Windows `BuildPlanner` dir via `/mnt/c` (`%USERPROFILE%` / config override) and refuses to create it unless `--create` is passed.
- **Done when:**
  - `cargo test --test export_tests` verifies: share codes round-trip through the worker with identical outputs, emitted `.build` JSON matches §2.6 schema, passive/skill IDs match PoB2's `BuildExportPoE2.BuildTable` (invoked with explicit `selection`) on fixtures, and warnings fire on Meta gems / Set 3 / unknown IDs.
  - `cargo clippy --all-targets -- -D warnings` passes.

### [x] M4.2 — Live Gameplay Co-Pilot (`poe2lab item-eval` & `poe2lab death-log`)
- **Spec refs:** §6.8, §7 (Milestone 4), §8 (Q9, Q10)
- **Depends on:** `M3.2`
- **Parallel with:** `M4.1`
- **Owned files:**
  - `src/copilot/mod.rs`, `src/copilot/item_eval.rs`, `src/copilot/death_log.rs`
  - `src/cli/copilot.rs`
  - `tests/copilot_tests.rs`, `tests/fixtures/items/`
  - *(Wire `pub mod copilot;` in `src/lib.rs` and `ItemEval`/`DeathLog` variants in `src/cli/mod.rs` — coordinate if running in parallel with M4.1)*
- **Deliverables & Contract:**
  1. `poe2lab item-eval --build <spec> [--item <file>] [--clipboard] [--slot <slot>] [--json]`:
     - Reads item text from `--item`, stdin, or Windows clipboard (`powershell.exe -NoProfile Get-Clipboard`).
     - Passes raw text straight to PoB2's item parser via Tier A `repSlotName`/`repItem` delta on **every active weapon set** (zero custom item parser in Rust).
     - Reports exact DPS, per-type Max Hit, resists, attributes, and Spirit deltas plus any unparsed item lines (`modLine.extra`).
  2. `poe2lab death-log --build <spec> --damage-type <...> --kind hit|dot --source <...> [--area-mods <...>] [--notes <...>] [--json]`:
     - Appends typed JSONL record to `builds/<slug>/deaths.jsonl`.
     - Cross-references the build's latest audit Pass 4 floors and prints which defensive layer/floor the death implicates.
- **Done when:**
  - `cargo test --test copilot_tests` verifies: `item-eval` accurately diffs fixture items against a loaded build across weapon sets and surfaces unparsed lines; `death-log` writes valid JSONL entries and maps damage types to the right Pass 4 floor.
  - `cargo clippy --all-targets -- -D warnings` passes.

---

## Milestone 5 — Tree Solver and Optimizer

### [x] M5.1 — Steiner Backbone, Greedy Path-Bundle Fill & Attribute Solver
- **Spec refs:** §6.10 (steps 1–4), §7 (Milestone 5)
- **Depends on:** `M3.2`
- **Parallel with:** `M5.2`
- **Owned files:**
  - `Cargo.toml` (add `rand = "0.9"` or latest compatible — only M5.1 touches `Cargo.toml` in M5)
  - `src/tree/steiner.rs`
  - `src/optimizer/greedy.rs`, `src/optimizer/attrs.rs`
  - `tests/optimizer_core_tests.rs`
- **Do NOT edit:** `src/cli/mod.rs`, `src/tree/weapon_set.rs`, `src/optimizer/supports.rs`, `src/optimizer/sensitivity.rs`
- **Deliverables & Contract:**
  1. **KMB Steiner backbone (`src/tree/steiner.rs`):** Minimum-point connected subgraph over class start + `spec.tree.required` nodes using Kou–Markowsky–Berman metric-closure MST + redundant-node pruning, respecting `unlockConstraint` and non-traversable masks.
  2. **Greedy path-bundle fill (`src/optimizer/greedy.rs`):**
     - Enumerates candidate path bundles (target notable, keystone, or jewel socket + shortest connecting nodes within remaining budget).
     - Scores each bundle by gain-per-point via Tier A `delta` (with objective: feasibility first via guardrail barrier, then boss `FullDPS` subject to `clear_primary` meeting `objective.clear_dps_floor` with `enemyIsBoss = "None"`).
     - **Benchmark jewel fix:** Whenever a bundle targets an empty jewel socket, jointly evaluates it with the fixed benchmark rare jewel from `profiles/starter_gear.toml` slotted in that socket (`repSlotName`/`repItem`, or Tier B if required by PoB2) so Jewel-behind-Notable sockets don't score zero.
     - Deterministic tie-breaking on node ID; re-verifies final incumbent via Tier C.
  3. **Generic attribute solver (`src/optimizer/attrs.rs`):** Assigns Str/Dex/Int on allocated `isGenericAttribute` nodes to eliminate attribute deficits first, then maximize remaining gain.
- **Done when:**
  - `cargo test --test optimizer_core_tests` proves: seeded determinism, 100% legal output (`validate_tree` + 0 engine drops), benchmark-jewel socket bundles score non-zero and can be selected, and greedy fill beats backbone-only on the objective at equal points.
  - `cargo clippy --all-targets -- -D warnings` passes.

### [x] M5.2 — Weapon-Set Split, Anoint Proposer, Support Ranker & Affix Sensitivity
- **Spec refs:** §6.10 (steps 5–6 + Support ranker + Sensitivity report), §7 (Milestone 5)
- **Depends on:** `M3.2`
- **Parallel with:** `M5.1`
- **Owned files:**
  - `src/tree/weapon_set.rs`
  - `src/optimizer/supports.rs`, `src/optimizer/sensitivity.rs`, `src/optimizer/anoint.rs`
  - `tests/optimizer_tools_tests.rs`
- **Do NOT edit:** `Cargo.toml`, `src/cli/mod.rs`, `src/tree/steiner.rs`, `src/optimizer/greedy.rs`, `src/optimizer/attrs.rs`
- **Deliverables & Contract:**
  1. **Weapon-set split (`src/tree/weapon_set.rs`):** Evaluates moving leaf branches from Set 0 into Weapon Set 1 / 2 (within per-set cap *Q* + *C* and strict connectivity rules) when skills bound to each set gain DPS without violating Pass 5 swap EHP/attribute/Spirit floors.
  2. **Anoint proposer (`src/optimizer/anoint.rs`):** Ranks unallocated notables that carry a `recipe` in `poe2.db` via Tier A `addNodes` (anointed node ID key) and returns top recommendations with emotion recipes.
  3. **Support ranker (`src/optimizer/supports.rs`):** For one socket group, tests every support accepted by PoB2 via Tier B `mutate` and reports exact DPS, Spirit, Mana, and attribute deltas (flagging conditional-padding supports via index).
  4. **Affix sensitivity report (`src/optimizer/sensitivity.rs`):** Evaluates fixed probe modifiers (e.g. `+100 Armour`, `+100 Life`, `+1 Skill Level`, `+20% Crit`, `+15% Ailment Magnitude`) via Tier A deltas to produce ranked gear stat weights.
- **Done when:**
  - `cargo test --test optimizer_tools_tests` verifies: legal WS1/WS2 split respecting Pass 5 swap safety, non-empty anoint rankings with valid recipes, legal support ranking sorted by real DPS delta, and reproducible sensitivity weights.
  - `cargo clippy --all-targets -- -D warnings` passes.

### [x] M5.3 — Optimizer Pipeline, CLI Commands & Entry-Criteria Benchmarks
- **Spec refs:** §6.10 (step 7 + pool gate), §7 (Milestone 5)
- **Depends on:** `M5.1`, `M5.2`
- **Parallel with:** —
- **Owned files:**
  - `src/optimizer/mod.rs`, `src/lib.rs`
  - `src/cli/optimize.rs`, `src/cli/mod.rs` (wire `solve-tree`, `optimize`, `supports`, `sensitivity`)
  - `tests/milestone5_tests.rs`
- **Deliverables & Contract:**
  1. Compose the full M5 pipeline in `src/optimizer/mod.rs`: Ascendancy → Steiner backbone → Greedy fill → Attribute assignment → Weapon-set split → Anoint proposal → Tier C full audit (starter + target gear).
  2. Wire CLI commands: `poe2lab solve-tree`, `poe2lab optimize [--seed N] [--milestone M]`, `poe2lab supports`, `poe2lab sensitivity` (all supporting `--json`).
  3. Measure real single-worker wall-clock optimization time on a full fixture and document in `docs/SPEC.md` whether the §6.10 entry criteria for **local search (SA)** or a **multi-worker pool** are met (only implement them if triggered!).
- **Done when:**
  - `cargo test --test milestone5_tests` passes ALL Milestone 5 criteria in `docs/SPEC.md` §7: seeded reproducibility, full audit pass in both starter and target gear, beats backbone-only at equal points.
  - `cargo clippy --all-targets -- -D warnings` passes.

---

## Milestone 6 — Discovery Aids and MCP

### [x] M6.1 — Saved Synergy Queries & Optional `poe.ninja` Radar
- **Spec refs:** §6.11, §7 (Milestone 6), §8 (Q11)
- **Depends on:** `M2.2`
- **Parallel with:** `M6.2`
- **Owned files:**
  - `Cargo.toml` (add optional `reqwest` feature if implementing live radar)
  - `src/synergy/mod.rs`, `src/synergy/radar.rs`
  - `src/cli/synergy.rs`
  - `tests/synergy_tests.rs`
  - *(Wire `pub mod synergy;` in `src/lib.rs` and `Synergy`/`Radar` in `src/cli/mod.rs` — coordinate if running in parallel with M6.2)*
- **Deliverables & Contract:**
  1. `poe2lab synergy [--mechanic <term>] [--include-unverified] [--limit 20] [--json]`: Saved SQLite/FTS5 queries pairing enablers and payoffs across gems, supports, uniques, ascendancies, and keystones/notables by shared tags/stat text — **defaulting to entities with full PoB2 coverage (`coverage` table)** so unmodelled mechanics are surfaced transparently rather than silently ranked.
  2. `poe2lab radar [--league <name>] [--skill <...>] [--unique <...>] [--json]`: Optional `poe.ninja` client behind feature/graceful offline fallback checking Softcore Trade build rarity & unique pricing once Q11 API shape is live-verified.
- **Done when:**
  - `cargo test --test synergy_tests` proves every entity ID returned by synergy queries resolves in `data/poe2.db`, coverage filtering works, and offline radar degrades cleanly.
  - `cargo clippy --all-targets -- -D warnings` passes.

### [x] M6.2 — Thin Local Stdio MCP Server (`poe2lab mcp`)
- **Spec refs:** §6.11, §7 (Milestone 6)
- **Depends on:** `M5.3`
- **Parallel with:** `M6.1`
- **Owned files:**
  - `src/mcp/mod.rs`
  - `src/cli/mcp.rs`
  - `tests/mcp_tests.rs`
  - *(Wire `pub mod mcp;` in `src/lib.rs` and `Mcp` variant in `src/cli/mod.rs` — coordinate if running in parallel with M6.1)*
- **Deliverables & Contract:**
  1. `poe2lab mcp` speaks standard stdio MCP JSON-RPC (`initialize`, `tools/list`, `tools/call`) wrapping `src/lib.rs` services directly: `doctor`, `query`, `node`, `eval`, `check_tree`, `audit`, `export`, `item_eval`, `solve_tree`, `optimize`, `supports`, `sensitivity`, `synergy`.
  2. Keeps one persistent `PobSupervisor` alive across tool calls in the MCP session (zero per-call boot latency).
- **Done when:**
  - `cargo test --test mcp_tests` spawns `poe2lab mcp` over stdio, completes `initialize` + `tools/list`, invokes core tools, and proves returned JSON matches the corresponding CLI `--json` output.
  - `cargo clippy --all-targets -- -D warnings` passes.

---

## Milestone 7 — Build Discovery & Handoff

- [ ] **M7** — Lock personal playstyle preferences, use `poe2lab` to take 3 original 1.0 build concepts through spec → audit → optimize, pick the winner, export desktop PoB2 share code + Windows `.build` files into `builds/export/`, and switch to live co-pilot mode.

---

## Milestone 8 — Multi-Character Profiles, Live Snapshots & Clipboard Watch

### [x] M8 — Character Profile Store, Active-Character CLI/MCP Wiring, Snapshot Diff & Live Clipboard Watch
- **Spec refs:** §6.8, §6.12, §7 (Milestone 8)
- **Depends on:** `M6.2` + Audit Fixes `F1`–`F12`
- **Parallel with:** `M9.1` *(strictly disjoint: `M8` owns Rust files only; `M9.1` owns `web/` only)*
- **Owned files:**
  - `src/character/mod.rs`, `src/character/store.rs`, `src/character/snapshot.rs`
  - `src/copilot/watch.rs`, `src/copilot/mod.rs`
  - `src/cli/character.rs`, `src/cli/snapshot.rs`, `src/cli/watch.rs`
  - `src/cli/{mod,eval,tree,audit,export,copilot,optimize}.rs`
  - `src/mcp/tools.rs`, `src/lib.rs`, `src/config.rs` (add `builds_dir()` helper if absent)
  - `tests/character_tests.rs`, `tests/snapshot_tests.rs`, `tests/watch_tests.rs`
- **Do NOT edit:** `Cargo.toml`, `web/`, `src/ui/`, `lua/`, `vendor/`
- **Deliverables & Contract:**
  1. **Character Profile Store (`src/character/store.rs`):**
     - `CharacterProfile` (`schema_version = 1`) persisted to `builds/<slug>/character.toml` with strict slug validation (reject `.`, `..`, path separators, Windows reserved names, non-`[a-z0-9_-]` chars).
     - `builds/.active` active-character pointer; resolution precedence `--char <slug>` > `POE2LAB_CHAR` > `builds/.active`.
     - Shared `resolve_spec_target(paths, explicit_input, char_override)` helper that resolves explicit file/XML/code OR character slug OR active character, returning the spec path plus character defaults (`current_milestone`, `guardrail_profile`, `slug`).
     - `char new` bootstraps a valid minimal legal `builds/<slug>/spec.toml` for the chosen playable 1.0 class (or imports `--from <spec|xml|code>`) and optionally sets active (`--activate` or auto-activates when no active character exists).
     - CLI: `poe2lab char new | list [--include-archived] | use <slug> | show [slug] | update [slug] | archive <slug> [--unarchive]` (all supporting `--json`).
  2. **Character-Aware Commands & MCP:**
     - Add optional `--char <slug>` (and active-character fallback when `<spec>` / `--build` is omitted) to `eval`, `check-tree`, `audit`, `export`, `item-eval`, `death-log`, `solve-tree`, `optimize`, `supports`, `sensitivity`. Keep 100% backwards compatibility when an explicit `<spec>` or `--build` path is passed!
     - Add MCP tools in `src/mcp/tools.rs`: `character_list`, `character_show`, `character_use`, `snapshot_diff` (and optional `char` param on existing build-taking MCP tools).
  3. **Live Snapshot Save & Diff (`src/character/snapshot.rs`, `poe2lab snapshot`):**
     - `poe2lab snapshot save [--char <slug>] [--from <spec|xml|code> | --clipboard] [--note "..."]` — parses via `load_buildspec_input`, validates against `PobSupervisor`, writes immutable `builds/<slug>/snapshots/<ts>_<id>.toml`, appends `snapshots/index.jsonl`, and updates `builds/<slug>/live.toml` (plus updates `character.current_level` if higher).
     - `poe2lab snapshot list [--char <slug>]`
     - `poe2lab snapshot diff [--char <slug>] [--from live|planned|<id>|<path>] [--to planned|live|<id>|<path>] [--milestone M]` — evaluates both via `PobSupervisor`, returns exact DPS/EHP/Max Hit/Spirit/Mana deltas, added/removed passive node IDs + names (via `PassiveGraph`), gem changes, and slot diffs.
  4. **Live Clipboard Loot Watcher (`src/copilot/watch.rs`, `poe2lab watch`):**
     - `LootEvalRecord` schema written to `builds/<slug>/loot_evals.jsonl` (`id`, `timestamp`, `item_name`, `base_type`, `slot`, `verdict`: `upgrade|sidegrade|downgrade|warning`, `dps_delta_pct`, `phys_max_hit_delta_pct`, `ehp_delta_pct`, `unparsed_lines`, `raw_text`, `report`).
     - `poe2lab watch [--char <slug>] [--interval-ms 400] [--once] [--from-dir <dir>] [--slot <slot>]` — detects PoE 2 item clipboard headers (`Item Class:` / `Rarity:`), deduplicates consecutive identical strings, evaluates via persistent `PobSupervisor` (`item_eval`), computes deterministic verdict (`warning` if unparsed lines on primary mods or missing attributes/Spirit; `upgrade` / `sidegrade` / `downgrade` by DPS & Max Hit deltas), prints crisp terminal summary (or JSONL with `--json`), and appends to `loot_evals.jsonl`. `--from-dir` evaluates every `.txt` file deterministically for offline testing.
- **Done when:**
  - `cargo test --test character_tests --test snapshot_tests --test watch_tests` passes (including multi-character CRUD, slug rejection, active-character fallback, snapshot save/diff parity, MCP tool coverage, and deterministic `--from-dir` loot watch + `loot_evals.jsonl` logging).
  - Full `cargo test` and `cargo clippy --all-targets -- -D warnings` and `cargo clippy --features radar-live --all-targets -- -D warnings` pass with zero warnings; `vendor/` stays clean.

---

## Milestone 9 — Interactive Local Viewer & Visual Skill-Tree Workbench

### [x] M9.1 — Interactive HTML5 Canvas Skill-Tree & Workbench Frontend (`web/`)
- **Spec refs:** §6.13, §7 (Milestone 9)
- **Depends on:** none *(frozen §6.13 REST JSON contract)*
- **Parallel with:** `M8` *(strictly disjoint: `M9.1` owns `web/` exclusively; zero Rust edits)*
- **Owned files:**
  - `web/index.html`
  - `web/styles.css`
  - `web/app.js`
  - `web/tree-canvas.js`
  - `web/panels/header.js`
  - `web/panels/stats.js`
  - `web/panels/skills_gear.js`
  - `web/panels/copilot.js`
  - `web/panels/explorer.js`
  - `web/mock_fixture.json`
  - `web/ui.test.mjs`
- **Do NOT edit:** any `.rs` file, `Cargo.toml`, `lua/`, `vendor/`, `docs/`
- **Deliverables & Contract:**
  1. **Zero-bundler modular ES6 dark ARPG workbench** adhering strictly to the §6.13 JSON API contract:
     - Bootstraps cleanly in 3 modes: (a) **Offline snapshot** if `window.__POE2LAB_BOOTSTRAP__` is defined, (b) **Demo mode** when `?demo=1` (loads `web/mock_fixture.json` with realistic Witch/Blood Mage nodes, curved orbit edges, audit passes, gems, gear, deaths, and loot evals), (c) **Live mode** fetching `/api/*` endpoints from §6.13.
  2. **60fps Interactive Canvas Skill Tree (`web/tree-canvas.js`):**
     - Mouse-wheel zoom toward cursor, click-and-drag pan, toolbar controls (*Center Start*, *Fit Allocated*, *Zoom Ascendancy*, *Toggle Live vs Planned Diff*, *Reset Preview*).
     - Renders curved orbital arcs when `orbit_x`/`orbit_y` are present and straight lines otherwise; distinct glyphs & colors for `class_start`, `asc_start`, `small`, `notable`, `keystone`, `jewel`, `attribute` (with Str/Dex/Int badge), `variant`, `choice`/`choice_option`.
     - Color-codes allocation sets: **Set 0** (gold), **Weapon Set 1** (crimson), **Weapon Set 2** (cyan), **Weapon Set 3** (violet), **Anointed** (amber halo), **Live vs Planned diff** (emerald = next to take, rose = respec).
     - **Leveling Milestone Slider** scrubbing `overview.staged_milestones` (`Act 1 → Act 3 → Act 6 → Early Maps → Endgame`) directly on the canvas with live point counts.
     - **Live Node Search & Highlight:** filters by name or stat text, highlights/pulses matches on canvas, and supports click-to-pan to any match.
     - **Rich Hover Tooltips & Interactive What-If Click Mode:** hovering shows full stats, `unlock_constraints`, `anoint_recipe`, and PoB2 `coverage` badge (`full`/`partial`/`none`). Clicking a node in *Preview Mode* calls `POST /api/characters/:slug/eval-preview` and displays instant `+DPS / +EHP / +Max Hit / +Points` + legality status, with *Apply & Save* (`POST /api/characters/:slug/tree/save`) and *Clear Preview* controls.
  3. **Workbench Panels (`web/panels/`):**
     - `header.js`: Character profile switcher dropdown (`GET /api/characters`, `POST /api/characters/active`), *New Character* modal (`POST /api/characters`), spec toggle (`Planned` / `Live`), milestone & guardrail selectors, quick *Copy PoB2 Code* & *Install `.build`* buttons (`POST /api/characters/:slug/export`).
     - `stats.js`: Headline DPS/EHP/Life/ES/Mana cards, Phys/Fire/Cold/Lightning/Chaos Max Hit bars vs Pass 4 floors (pass/warn/fail), Resist & Overcap badges, Spirit & Mana gauges, full 6-pass Anti-PoB-Warrior Guardrail Audit breakdown & coverage warnings.
     - `skills_gear.js`: Active skill groups + linked supports, one-click *Rank Supports* (`POST .../supports`) and *Affix Sensitivity* (`POST .../sensitivity`) tables, equipped gear slot cards, and raw `Ctrl+C` item paste box (`POST .../item-eval`) showing instant DPS/Max Hit/Resist deltas.
     - `copilot.js`: Recent `poe2lab watch` loot drop history table (color-coded Upgrade/Sidegrade/Downgrade) + 1.0 Death Recap log viewer and quick *Log Death* form (`POST .../deaths`).
     - `explorer.js`: Mechanics & Synergy drawer wrapping `GET /api/search` (FTS5 over gems/supports/uniques/passives) and `GET /api/synergy` (with coverage toggle).
  4. **Automated Node Test Suite (`web/ui.test.mjs`):** Uses built-in `node:test` (`node --test web/ui.test.mjs`) to verify pure state/geometry/diff/filtering/tooltip/API-client/bootstrap helpers and validate `web/mock_fixture.json` strictly matches §6.13 schemas, plus syntax-checks every `.js` module.
- **Done when:**
  - `node --test web/ui.test.mjs` passes 100% with zero external npm dependencies.
  - All HTML/CSS/JS files are clean, accessible, responsive, and conform strictly to §6.13 API field names.

### [ ] M9.2 — Local Loopback UI Server, Tree Geometry API, Offline HTML Export & E2E (`poe2lab ui`)
- **Spec refs:** §6.12, §6.13, §7 (Milestone 9)
- **Depends on:** `M8`, `M9.1` *(sees BOTH merged `src/character/` and merged `web/`)*
- **Parallel with:** — *(final integration wave)*
- **Owned files:**
  - `Cargo.toml`, `Cargo.lock` (add `axum = "0.8"`, `tokio = { version = "1", features = ["rt-multi-thread", "macros", "net", "signal"] }`, `tower-http = { version = "0.6", features = ["fs"] }` — or lean equivalent; keep compile fast and zero warnings)
  - `src/ui/mod.rs`, `src/ui/geometry.rs`, `src/ui/api.rs`, `src/ui/server.rs`, `src/ui/export_html.rs`, `src/ui/open_browser.rs`
  - `src/cli/ui.rs`, `src/cli/mod.rs`, `src/lib.rs`, `src/config.rs` (add `web_dir()`)
  - `tests/ui_e2e_tests.rs`
- **Do NOT edit:** `lua/`, `vendor/`, `src/pob/`
- **Deliverables & Contract:**
  1. **Tree Geometry Extractor (`src/ui/geometry.rs`):**
     - Reads `vendor/poe2-skilltree-export/data.json` + `PassiveGraph` + `data/poe2.db` (`coverage` + anoint recipes) to emit the exact §6.13 `/api/tree/geometry` payload for any playable 1.0 `(class, ascendancy)` with `overridePairs` applied, real `(x, y)` coordinates, `bounds`, curved orbital `connections` (`orbit`, `orbit_x`, `orbit_y`), and PoB2 coverage badges. Caches per `(class, ascendancy)` in memory.
  2. **Loopback HTTP Server & REST API (`src/ui/server.rs`, `src/ui/api.rs`):**
     - Strictly binds to `127.0.0.1:<port>` (default `3737`, supports `--port 0` for ephemeral test port).
     - Shares one persistent `Arc<Mutex<PobSupervisor>>` + `PassiveGraph` + `IndexDb` across requests (using `tokio::task::spawn_blocking` so PoB2 calls never block the async runtime).
     - Implements EVERY endpoint in §6.13 (`/api/health`, `/api/characters`, `/api/characters/active`, `/api/characters/:slug`, `/api/tree/geometry`, `/api/characters/:slug/overview`, `/api/characters/:slug/eval-preview`, `/api/characters/:slug/tree/save`, `/api/characters/:slug/item-eval`, `/api/characters/:slug/supports`, `/api/characters/:slug/sensitivity`, `/api/characters/:slug/export`, `/api/characters/:slug/deaths`, `/api/search`, `/api/synergy`) — cross-verified against every `fetch(...)` path and JSON field consumed by `web/` (from `M9.1`)!
     - Serves `web/` static files at `/` with proper MIME types (`text/html`, `text/css`, `application/javascript`, `application/json`).
  3. **Browser Auto-Open & Offline HTML Snapshot (`src/ui/open_browser.rs`, `src/ui/export_html.rs`, `src/cli/ui.rs`):**
     - `poe2lab ui [--port 3737] [--char <slug>] [--open] [--export-html <path>]`
     - `--open` opens `http://127.0.0.1:<port>` cleanly on WSL2 (`cmd.exe /C start` / `powershell.exe Start-Process`) or Linux (`xdg-open`).
     - `--export-html <path>` reads `web/` assets, bundles CSS + JS inline (converting ES module imports cleanly or bundling into a single self-contained script), injects `window.__POE2LAB_BOOTSTRAP__` (`offline: true`, character list, geometry, overview) with safe `</script>` escaping, and writes a single offline `.html` file.
  4. **Full End-to-End Integration Suite (`tests/ui_e2e_tests.rs`):**
     - Boots the real `axum` server on `127.0.0.1:0` with a temp workspace + real `data/poe2.db` + real `PobSupervisor`.
     - Verifies: `/api/health`, character create/list/switch, `/api/tree/geometry` for Witch/Blood Mage & Shadow/Infiltrator (exact 5,422 real nodes, valid bounds, curved orbit edges, class overrides), `/overview` (eval + 6-pass audit + staged milestones), `/eval-preview` Tier A what-if node add matching real PoB2 deltas, `/tree/save` rejecting illegal disconnected trees with HTTP 422 and saving legal trees, `/item-eval`, `/deaths`, `/search`, `/synergy`, `/export`, static `web/` serving, AND `--export-html` producing a valid self-contained HTML artifact containing `window.__POE2LAB_BOOTSTRAP__`.
- **Done when:**
  - `cargo test --test ui_e2e_tests` passes, `node --test web/ui.test.mjs` passes, full `cargo test` passes, `cargo clippy --all-targets -- -D warnings` & `--features radar-live` pass with 0 warnings, and `vendor/` is clean.
