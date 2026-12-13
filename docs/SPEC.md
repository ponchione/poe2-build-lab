# poe2-build-lab — Technical Specification & Phased Implementation Plan

*Version 2.0 · Revised 2026-12-11 · Target: Path of Exile 2 v1.0 (Conquerors of Wraeclast)*

---

## 1. Mission and Principles

**Goal:** a local, deterministic toolkit (`poe2lab`) to design, evaluate, audit, export and live-tune an original, non-meta PoE 2 v1.0 Softcore Trade build from Act 1 through endgame.

**Division of labour:** the LLM proposes builds. Headless `PathOfBuilding-PoE2` (PoB2) computes them. `poe2lab` owns what PoB2 does not enforce: tree legality, honest configuration, model-coverage reporting and export.

Three principles shape every module. Each follows from engine behaviour measured in §2.

1. **PoB2 computes whatever it is given.** It drops illegal passives without an error and only warns on overspent points. `poe2lab` validates a build before the engine sees it and checks the applied state afterwards.
2. **PoB2 does not model everything.** About a third of the new ascendancies' stat lines parse today. Every result reports which lines the engine ignored, and unmodelled mechanics are never ranked by number.
3. **Results are tied to pinned upstream.** PoB2 `dev` changes daily during launch. Every result records the SHAs it was computed against, and bumps are explicit.

---

## 2. Verified Baseline

Everything in this section was checked on 2026-12-11 by building the runtime and running probes against a copy of `vendor/`. The figures describe these pins, not the game. Re-verify after any bump of `vendor.lock` (§6.1).

| Component | Pin |
| :--- | :--- |
| `PathOfBuildingCommunity/PathOfBuilding-PoE2` (`dev`) | `dcfa74d121b8c4763270b2524bf000428176a774` |
| `grindinggear/poe2-skilltree-export` (tag `1.0.0`) | `73854d1d3484e99dac5a4f82f3b6e0ab9ee45c18` |
| `LuaJIT/LuaJIT` | `2460b3ff93a1c955de3d62cfc825de7d68dc272e` (reports `2.1.1784580905`) |
| `starwing/luautf8` (tag `0.1.6`) | `1bb70d45208d4033dcc75efee968be70534dd3ab` |

### 2.1 Runtime

- PoB2's own `Dockerfile` pins the same LuaJIT commit. PoB2 source uses `+=`, `continue` and `?.`, and they parse on that commit. `a?.b.c` does not short-circuit `.c`.
- LuaJIT builds in about 4 s with `gcc` and `make`, no sudo. lua-utf8 is one `gcc -shared` of `lutf8lib.c` against the LuaJIT headers.
- Unmodified `src/HeadlessWrapper.lua` boots and populates `build.calcsTab.mainOutput`. Boot and calculation wrote no files into the checkout.
- Boot requirements:
  - Working directory `vendor/PathOfBuilding-PoE2/src`.
  - `LUA_PATH=../runtime/lua/?.lua;../runtime/lua/?/init.lua`, and `LUA_CPATH` pointing at `lua-utf8.so`.
  - `REGENERATE_MOD_CACHE` unset. When it is `1`, PoB2 skips the shipped mod cache and rewrites `Data/ModCache.lua` inside the checkout (`Modules/Main.lua:123`, `:315`).
  - `CI` is read into `continuousIntegrationMode` (`HeadlessWrapper.lua:40`), which nothing reads at this pin. The supervisor clears it so a later upstream use cannot change results.
- `Launch.lua:20` sets the GC pause to 400 during load, so any GC tuning done before load is overwritten.
- Boot prints about 113 lines to stdout unless `print` is replaced before the wrapper is loaded.
- On a startup failure the wrapper blocks on `io.read("*l")` (`HeadlessWrapper.lua:48`). Runtime errors are caught by `PCall` and stored in `launch.promptMsg` instead of being raised.
- `Inflate` and `Deflate` are stubs that return `""`. At this pin their callers are import, trade, party and timeless-jewel UI code; no `Calc*.lua` module calls them.

### 2.2 Measured cost

One worker on one core. The M0 probe build was a Shadow with 112 passives, 3 skill groups in Full DPS and 3 items. M1 re-measured end-to-end RPC costs (including JSON IPC serialization of ~933 output keys and full applied-state/coverage inspection) on the first realistic full-gear 1.0 fixture (`tests/fixtures/regress/shadow_infiltrator_endgame.toml`: Level 92 Shadow/Infiltrator, 104 allocated passives across WS0/WS1/WS2, 4 skill groups with 3 in Full DPS, 17 equipped items including jewel/flasks/charms):

| Operation | M0 in-Lua probe (3 items) | M1 worker RPC (17 items, full JSON) |
| :--- | ---: | ---: |
| Worker boot | 1.5–3 s CPU | ~1.3 s wall |
| Load build XML and calculate (`load`) | 133 ms | 268 ms warm avg (415 ms cold) |
| Re-import tree and recalculate | 55 ms | — |
| Full recalculation (`BuildOutput()` / Tier B `mutate`) | 18 ms | 63.4 ms avg (includes coverage + echo) |
| Tier A `delta` per node, with Full DPS | 3.9 ms | 13.7 ms/node |
| Tier A `delta` per node, without Full DPS | 1.1 ms | 12.4 ms/node |

- **IPC note:** On the M1 fixture, serializing all ~933 scalar `mainOutput` keys across JSON-lines dominates Tier A `delta` cost (~10 ms/override vs ~1–4 ms Lua calculation). If M5 optimization batches need higher throughput, projecting a requested subset of keys per delta call will recover most of that headroom without changing worker count.
- **Memory:** ~298–316 MB RSS at boot; ~385 MB after light work and up to ~847 MB after sustained multi-load/delta loops (because `Launch.lua:20` sets LuaJIT GC pause to 400). The Lua heap is 130–165 MB after a full collection.
- **Agreement:** Tier A calculator deltas equalled Tier C full loads across Set 0, WS1, WS2, and WS3 candidates (`tests/milestone1_tests.rs`).
- **Order independence:** evaluating candidate batches forwards and backwards gave bit-for-bit identical results, and a worker after 1,000 unrelated evaluations matched a fresh worker bit-for-bit.

### 2.3 Passive tree data

- `data.json` has 5,593 node keys: a `root` pseudo-node, 170 placeholder nodes with a null `id`, and 5,422 real nodes. PoB2 exposes exactly the same 5,422.
- The placeholders belong to unreleased ascendancies: `Druid3`, `Duelist3`, `Ranger2`, `Shadow3`, `Marauder1–3`, `Templar1–3`.
- `classes` has 12 entries. Marauder and Templar have no ascendancies. 27 ascendancy ids are named, including `Witch3b` (Abyssal Lich).
- Edges: `in`/`out` from `data.json`, minus 740 mastery edges and one self-loop (node 35653), equal PoB2's `linked` graph of 5,695 edges.
- Node kinds: 1,326 notables, 38 keystones, 435 mastery nodes, 305 generic attribute nodes.
- Jewel sockets: 67 `isJewelSocket` nodes.
  - 60 ordinary, 5 Sinister, Zarokh's Gift, and the Lich notable Crystalline Phylactery.
  - 46 border a notable (32 border only notables). 16 of the 61 connected sockets are dead ends; the rest are pass-through nodes.
  - `jewelSlots` lists 68 ids, one of which (43398) is not a node. Use `isJewelSocket`.
- Item-granted nodes: 23 `isBlighted` nodes have no edges (17 notables and 6 sockets). They are reached only through item mods such as an amulet's "Allocates X" (`GrantedPassive` in `ModParser.lua:5980–5981`). 960 nodes carry an anoint `recipe`.
- Generic attribute nodes offer Strength, Dexterity or Intelligence. One allocated without a choice grants nothing.
- Gated nodes: 225 have `unlockConstraint`. 197 need the Oracle node 5571; 28 need other listed nodes.
- Choice nodes: 15 `isMultipleChoiceVariant` nodes carry `variantEffects`. Master at Arms has one `isMultipleChoice` parent with 3 options.
- Free and point-granting nodes: 10 `isFree` (PoB2 `isFreeAllocate`), 5 with `grantedPassivePoints`.
- Weapon-set nodes:
  - Witchhunter's Weapon Master converts 100 passive points to weapon-set points.
  - Master at Arms' Manifold Master (node 50042) converts 6 and grants an additional Weapon Set.
- `overridePairs` map a node id to a `skillOverrides` id. They replace the node's content for that class and leave edges unchanged. Shadow has 35, Duelist 30, and `Witch3b` has 13 at ascendancy level.
- Quest weapon-set points (`Data/QuestRewards.lua`): cumulative 4, 8, 12, 16, 22, 24 after Acts 1–6.

### 2.4 Engine behaviour the design depends on

| Behaviour | Evidence |
| :--- | :--- |
| Disconnected passives are dropped without an error | 113 requested, 112 kept |
| Weapon-set path violations are dropped without an error | 10 of 10 Set 2 nodes behind Set 1 nodes removed |
| Overspent points only warn | 160 passives at level 90 calculated; the warning appears in `build.controls.warnings.lines` |
| Weapon Set 3 passives are accepted without the granting node | 13 of 13 kept on a Shadow |
| `ImportFromNodeList`'s `hashOverrides` takes prebuilt node tables | `{nodeId = "Dexterity"}` raised no error and changed nothing |
| An unresolved gem becomes a gem with `gemData == nil`, with no error | An unknown `gemId`, or a stale name such as "Shock Conduction" |
| `BuildExportPoE2.Export` without `selection` returns empty lists | 0 passives, 0 skills, 0 items |
| `BuildExportPoE2.Export` crashes on a gem with `gemData == nil` | `BuildExportPoE2.lua:155` |
| Charms are capped at 3 | `CalcPerform.lua:1836`; slots `Charm 1`–`3` only |
| Quest-reward config toggles default on | `ConfigOptions.lua:68`; includes 100 Spirit across Acts 1–5 |
| `resistancePenalty` defaults to Endgame (−60%) | `ConfigOptions.lua` |
| Boss skill presets are PoE 1 bosses | `Data/BossSkills.lua` (Atziri, Shaper, Sirus, Maven) |
| A hand-written save XML loads fully | `Build`, `Tree`, `Skills`, `Items` and `Config` sections all applied; gems resolved from `gemId` alone |
| A skill group's weapon-set flags bind it to a set | A group with `set1="false"` resolved to Set 2 |
| The calculator override honours a node's weapon set | A node added with `allocMode = 2` changed 35 outputs on Set 2 and none on Set 1 |

### 2.5 Model coverage

Share of passive stat lines that PoB2 parses fully. This is an approximation from matching `data.json` stat text against `Data/ModCache.lua`.

| Scope | Fully parsed |
| :--- | ---: |
| Main-tree notables | 80% |
| Keystones | 62% |
| Assassin (`Shadow1`) | 32% |
| Infiltrator (`Shadow2`) | 26% |
| Master at Arms (`Duelist1`) | 27% |
| Knight (`Duelist2`) | 32% |
| Older ascendancies sampled | 73–81% |

- An unparsed line contributes nothing. A partially parsed line keeps the parsed half, which can drop a condition and overstate the result.
- PoB2 exposes the same information at runtime: `node.unknown` and `node.extra` on passives (`PassiveTree.lua:515–518`), and `modLine.extra` on item mod lines (`Item.lua`).
- Unique data is empty for axes, claws, daggers, flails, swords and trap tools (`Data/Uniques/*.lua`), and `Special/New.lua` is empty.

### 2.6 The `.build` format

From GGG's developer docs (`pathofexile.com/developer/docs/game`), labelled "Version: 1 (Experimental)". A leading `?` marks a field the docs show as optional.

| Type | Fields |
| :--- | :--- |
| `Build` | `name`, `?author`, `?link`, `?description`, `?ascendancy`, `?passives`, `?skills`, `?inventory_slots` |
| `BuildPassive` | `id`, `?level_interval`, `?weapon_set` (0–2), `?additional_text` |
| `BuildSkill` | `id`, `?level_interval`, `?additional_text`, `?support_skills` |
| `BuildSupport` | `id`, `?level_interval`, `?additional_text` |
| `BuildInventorySlot` | `inventory_id`, `?slot_x`, `?slot_y`, `?level_interval`, `?unique_name`, `?additional_text` |

- Passives, skills and supports may also be bare id strings.
- There is no field for an attribute choice, a variant choice, a jewel, or a third weapon set.
- "Meta gems are currently not supported."
- `level_interval` is described only as "a level range", with the example `[0, 100]`.
- Text markup uses short tags: `<b>{…}`, `<i>{…}`, named colours such as `<red>{…}`, and `<rgb(255, 255, 255)>{…}`. Tags nest.
- Windows directory: `C:/Users/<name>/Documents/My Games/Path of Exile 2/BuildPlanner`.
- PoB2 maps slots in `Data/InventorySlots.lua`. Flasks and charms share `Flask1` with `slot_x` 0–4.

---

## 3. Locked Decisions

| Decision | Choice | Rationale |
| :--- | :--- | :--- |
| **Core stack** | Rust crate `poe2lab` (`rustc 1.100.1`, edition 2024) plus a Lua bridge over the unmodified `vendor/PathOfBuilding-PoE2` | Typed schemas for builds, RPC and `.build` files; one binary; reproducible tests. Speed is not the reason: the engine is the bottleneck (§2.2). Everything that touches PoB2 state lives in Lua, so expect 1,000–2,000 lines of bridge, not 300. |
| **Build loading** | A `BuildSpec` is rendered to PoB2's save-file XML and loaded with `loadBuildFromXML` | PoB2 must keep reading its own save files, so this is its most stable input. A hand-written minimal XML loaded correctly, including weapon sets and attribute choices. The same XML feeds share codes. |
| **Workers** | One persistent worker | One core delivers 250–900 delta evaluations per second (§2.2). A pool is added only if M5 measures a need. |
| **LuaJIT runtime** | Pinned build in gitignored `.runtime/` via `scripts/setup-luajit.sh` | The pin is the commit PoB2's own Docker image uses. |
| **Upstream** | SHAs locked in a committed `vendor.lock`; bumps are explicit and trigger a regression run | `dev` moves daily. Results must be reproducible. |
| **`.build` writer** | Rust serializer written against GGG's schema (§2.6) | PoB2's exporter omits `level_interval` and attribute choices and fails without an error on a missing `selection`. It is used only as a cross-check in tests. |
| **Open-source reuse** | No code coupling to `poe2brain` or `pob2-mcp` | Decision carried over from v1's audit, which this revision did not repeat. |
| **Interface** | JSON-first CLI (`poe2lab … --json`); stdio MCP server last | The CLI serves agents, shell use and tests. MCP wraps the same library once it is stable. |
| **Guardrail profile** | Named profiles in `profiles/guardrails.toml`, default `balanced` | Thresholds are the player's risk preference and stay tunable. |
| **Game target** | Windows Steam client on the WSL2 host; exports are written through `/mnt/c` | `powershell.exe` and `clip.exe` are on PATH, so no native Windows build is needed. |

---

## 4. System Architecture

```mermaid
flowchart TB
    User["Player and AI agent"] --> CLI["poe2lab CLI (--json)"]
    User --> MCP["poe2lab mcp (M6)"]
    CLI --> Core["poe2lab core library"]
    MCP --> Core

    subgraph Inputs["Pinned and curated inputs"]
        Lock["vendor.lock"]
        PoB["vendor/PathOfBuilding-PoE2"]
        Tree["vendor/poe2-skilltree-export/data.json"]
        Profiles["profiles/*.toml"]
        Overlay["overlays/patch_1_0.toml"]
    end

    subgraph Engine["poe2lab modules"]
        Spec["BuildSpec + XML writer"]
        Legal["Tree model + legality validator"]
        Bridge["PoB2 bridge (one LuaJIT worker)"]
        Guard["Guardrail audit (6 passes)"]
        Export["Exporters: share code, .build"]
        Copilot["Co-pilot: item-eval, death log"]
        Index["Mechanics index (SQLite + FTS5)"]
        Solver["Tree solver + optimizer"]
    end

    Core --> Spec
    Spec --> Legal
    Tree --> Legal
    Legal --> Bridge
    PoB --> Bridge
    Bridge --> Guard
    Profiles --> Guard
    Guard --> Export
    Guard --> Solver
    Bridge --> Copilot
    Bridge --> Solver
    PoB --> Index
    Tree --> Index
    Overlay --> Index
    Lock --> PoB
    Lock --> Tree
```

---

## 5. Repository Layout

```text
poe2-build-lab/
├── Cargo.toml, Cargo.lock
├── vendor.lock                   # Pinned SHAs: PoB2, skilltree export, LuaJIT, luautf8
├── AGENTS.md, README.md
├── docs/                         # BRIEF.md, SPEC.md
├── scripts/
│   ├── sync-upstream.sh          # Checks out the SHAs in vendor.lock; --update bumps them
│   └── setup-luajit.sh           # Builds the pinned runtime into .runtime/
├── lua/
│   ├── pob2_worker.lua           # JSON-lines bridge over HeadlessWrapper.lua
│   └── dump_gamedata.lua         # Dumps PoB2 data tables to JSON for the index (M2)
├── overlays/patch_1_0.toml       # Day-1 entities missing upstream, each with a source URL
├── profiles/
│   ├── guardrails.toml           # balanced (default), relaxed, active
│   ├── milestones.toml           # Level, act, config baseline per milestone
│   └── starter_gear.toml         # Deterministic starter-gear templates and benchmark jewels
├── src/
│   ├── lib.rs, main.rs, config.rs
│   ├── cli/                      # doctor, eval, check-tree, audit, export, item-eval, ...
│   ├── buildspec/                # BuildSpec schema, XML writer, share-code codec
│   ├── pob/                      # Worker supervisor, protocol types, delta tiers
│   ├── tree/                     # Graph from data.json, legality validator, Steiner
│   ├── guardrails/               # Six audit passes, milestone contexts
│   ├── export/                   # .build serializer and installer
│   ├── copilot/                  # item-eval, death log
│   ├── db/, ingest/              # SQLite + FTS5 index (M2)
│   ├── optimizer/                # Greedy allocator, weapon-set split, support ranker (M5)
│   └── mcp/                      # stdio MCP server (M6)
├── tests/
│   └── fixtures/                 # Desktop-saved XMLs, .build spike files, output-key dump
├── builds/                       # <slug>/spec.toml, deaths.jsonl, export/
├── .runtime/                     # (gitignored) luajit, lua-utf8.so, manifest.json
├── data/                         # (gitignored) poe2.db, caches
└── vendor/                       # (gitignored) upstream checkouts
```

Crates: `clap`, `serde`, `serde_json`, `toml`, `quick-xml`, `flate2`, `base64`, `rusqlite` (bundled, FTS5), `rand` (seeded), `thiserror`, `anyhow`, `tracing`. `reqwest` is an optional feature for the radar (M6).

---

## 6. Module Specifications

### 6.1 Runtime and vendor lock

**`vendor.lock`** records the four pins in §2. `scripts/sync-upstream.sh` checks out exactly those SHAs. `--update` moves PoB2 to the head of `dev`, rewrites the lock, and prints the command for the regression run (`poe2lab regress`, M1), which re-evaluates every fixture and reports changed outputs.

**`scripts/setup-luajit.sh`**
1. Builds LuaJIT at the locked commit into `.runtime/bin/luajit`.
2. Compiles `lutf8lib.c` at the locked tag into `.runtime/lib/lua-utf8.so`.
3. Runs smoke tests: extended syntax parses, `require("lua-utf8")` succeeds, and `HeadlessWrapper.lua` boots with a populated `mainOutput`.
4. Writes `.runtime/manifest.json` with the SHAs built.

**`poe2lab doctor [--json]`** checks that:
- `.runtime/` exists and matches `vendor.lock`.
- Vendor checkouts match `vendor.lock` and have a clean working tree, before and after a worker boot.
- A worker boots and answers `hello`; it reports boot time and RSS.
- WSL interop works (`powershell.exe` reachable) and whether the BuildPlanner directory exists.

### 6.2 PoB2 bridge

`lua/pob2_worker.lua` runs in one persistent LuaJIT process started by `src/pob/`.

**Startup**
- The supervisor sets the working directory and environment from §2.1 and clears `REGENERATE_MOD_CACHE` and `CI`.
- The worker replaces `print` with a stderr writer before `dofile("HeadlessWrapper.lua")`, so stdout carries only protocol frames.
- After load it replaces `Inflate` and `Deflate` with functions that raise an error, so a future engine path that needs compression fails loudly.
- It then writes one `hello` frame: tree version, LuaJIT version and PoB2 version string.
- The supervisor sends nothing before `hello`. If `hello` does not arrive within the boot timeout it kills the process and reports captured stderr. This covers the blocking `io.read` on startup failure.
- The worker exits on stdin EOF.

**Protocol:** newline-delimited JSON, one response per request, matched by `id`.

| Method | Purpose |
| :--- | :--- |
| `load` | Load build XML, recalculate, and return a `state_id` plus the applied-state report |
| `eval` | Full outputs for a given weapon set and main socket group, with coverage and warnings |
| `delta` | A batch of Tier A overrides against a `state_id`; one result per override, in order |
| `mutate` | A Tier B in-place change followed by a full recalculation |
| `save_xml` | `build:SaveDB()` output, for parity tests |
| `shutdown` | Clean exit |

**Applied-state report.** Returned by `load` and `mutate`. Any non-empty mismatch list makes the response an error (`APPLIED_STATE_MISMATCH`).
- Class, ascendancy and level actually applied.
- Passives kept, with weapon set, and the list of requested passives that were dropped.
- Attribute choice per generic attribute node, and any left unassigned.
- Variant choice per variant node.
- Gems whose `gemData` is nil.
- Requested items that are not equipped in their slot.
- Config inputs that differ from PoB2's defaults.
- PoB2's own `build.controls.warnings.lines`.
- Coverage flags for allocated passives and equipped item lines (§2.5).

**Error model**
- Every handler runs under `xpcall`. After each `OnFrame` the worker checks `launch.promptMsg` and returns it as an error.
- An error during `load` or `mutate` marks the worker poisoned. The supervisor kills it, starts a new one and reloads the base state. The worker never tries to restore state.
- Each request has a timeout. A timeout is handled as poisoning.

**Delta tiers.** Times are from §2.2.

| Tier | Mechanism | Covers | Cost |
| :--- | :--- | :--- | ---: |
| A | Calculator override from `calcsTab:GetMiscCalculator()` | Add or remove passives in any weapon set, replace one item or jewel, toggle a flask or charm, select weapon set or main socket group | 1–4 ms |
| B | In-place change, then `BuildOutput()` | Moving an allocated passive between weapon sets, attribute choice, gem or support swap, config change | 20–60 ms |
| C | Full `load` | Anything else, and every new base state | ~130 ms |

- Override fields come from the `CalcOverride` annotation in `Modules/Calcs.lua`: `addNodes`, `removeNodes`, `repSlotName`, `repItem`, `toggleFlask`, `toggleCharm`, `weaponSet`, `mainSocketGroup`.
- To add a passive in a weapon set, the worker sets the candidate node's `allocMode` for the call and restores it afterwards.
- Every candidate that becomes an incumbent or is reported to the user is re-evaluated through Tier C.
- Batches are synchronous and results keep request order, so seeded runs are reproducible.

### 6.3 BuildSpec

`BuildSpec` is the single typed description of a build. It is stored as `builds/<slug>/spec.toml`, and JSON is accepted on the CLI. All ids are upstream ids and are treated as opaque strings or integers.

The example shows the shape only. Its ids are real, but it is not a legal tree.

```toml
[meta]
slug = "example"
milestone = "endgame"
profile = "balanced"
core_mechanics = ["gem:Metadata/Items/Gem/SkillGemFireball"]   # entities the concept depends on

[character]
class = "Shadow"
ascendancy = "Shadow1"                 # GGG internal id, "" for none
level = 92

[tree]
nodes = [10364, 42857]                 # GGG node ids, weapon set 0; class start is implied
weapon_set_1 = [42076]
weapon_set_2 = []
weapon_set_3 = []                      # legal only with an additional Weapon Set
attributes = { str = [4203], dex = [5702], int = [] }
variants = {}                          # variant node id -> effect id
jewels = { 26725 = "jewel-1" }         # socket node id -> item key
required = []                          # nodes the optimizer must include (§6.10)

[[skills]]
role = "clear_primary"                 # clear_primary, boss, movement, maintenance_buff, ...
sets = [1]                             # weapon sets this group is bound to
full_dps = true
gems = [
  { id = "Metadata/Items/Gem/SkillGemFireball", level = 20, quality = 0 },
  { id = "Metadata/Items/Gems/SupportGemIgnition" },
]

[[items]]
key = "ring-1"
slot = "Ring 1"                        # PoB2 slot name
raw = """
Rarity: RARE
...
"""

[starter_gear]
priorities = ["maximum Life", "elemental resistances", "attributes"]   # ordered, for Pass 3

[objective]
clear_dps_floor = 20000                # for the optimizer (§6.10)

[[answers]]                            # ailment answers checked by Pass 4
ailment = "freeze"
kind = "charm"
item = "charm-1"

[[uptime_claims]]
var = "conditionEnemyShocked"          # PoB2 config input (illustrative name)
value = true
source = { kind = "gem", id = "..." }
uptime = 0.9
```

- **Milestone variants.** `spec.toml` describes the endgame target. An optional `spec.<milestone>.toml` overrides any section for an earlier milestone. Where none exists, the variant is derived:
  - The tree is a legal prefix of the target tree within that milestone's budget. It follows the solver's allocation order, or breadth-first order from the class start for a hand-written tree.
  - Gems are capped at the milestone's gem level and support count.
  - Gear is the starter-gear template (§6.6, Pass 3).
  - A derived variant is audited like any other spec.

- **XML writer.** `src/buildspec/` renders a `BuildSpec` plus a milestone context (§6.5) to PoB2 save XML. The reference is `build:SaveDB()` output.
  - `<Spec>` carries `classInternalId`, `ascendancyInternalId` and `nodes`.
  - Weapon sets go in `<WeaponSetN nodes="…"/>`.
  - Attribute choices go in `<Overrides><AttributeOverride strNodes dexNodes intNodes/>`, and all three attributes must be present.
  - Variant choices go in `<VariantOverride nodeId effectId/>`.
  - Skill groups carry `set1`, `set2`, `set3` and `includeInFullDPS`.
  - Gems are written with `gemId`, never by name alone.
- **Share codes.** The codec is in Rust: XML, zlib deflate, base64 with `+`→`-` and `/`→`_`, matching `ImportTab.lua:136`.
- **Round trip.** `BuildSpec → XML → load → save_xml → BuildSpec` must be the identity on every fixture.

### 6.4 Passive tree model and legality

**Graph (`src/tree/graph.rs`).** Built from `data.json`:
- Drop `root`, nodes with a null `id`, mastery nodes, mastery edges and self-loops.
- Keep only classes with at least one named ascendancy, and only named ascendancies.
- Apply the class's `overridePairs`, then the ascendancy's, as content replacement. Edges do not change.
- Invariant, tested in M3: the resulting node and edge sets equal PoB2's `spec.nodes[*].linked` graph (5,422 nodes and 5,695 edges at the current pins).

**Legality validator (`src/tree/legality.rs`).** Runs before every `load`. It ports PoB2's own rules, because PoB2 applies them by dropping nodes or warning instead of rejecting.

1. **Connectivity.** A weapon-set-0 node must reach the class start through weapon-set-0 nodes. A weapon-set-*i* node must reach it through nodes of set 0 or *i* (`CanPathThroughAllocMode`, `PassiveSpec.lua:984`). Ascendancy nodes connect only within their ascendancy, from its start node.
2. **Global nodes.** Keystones, jewel sockets and ascendancy nodes are always weapon set 0 (`PassiveSpec.lua:1113–1118`).
3. **Point budget**, from `Build.lua:1025–1075`:
   - *m* = weapon-set-0 main-tree nodes, *wᵢ* = nodes in set *i*.
   - *Q* = quest weapon-set points for the act (§2.3).
   - *E* = the engine's `ExtraPoints`, *C* = its `PassivePointsToWeaponSetPoints`.
   - Rule: *m* + max(*wᵢ*) ≤ (level − 1) + *Q* + *E*, and each *wᵢ* ≤ *Q* + *C*.
   - `strict_ws_pool` (default on until Q5 in §8 is answered) also requires *m* ≤ max(0, level − 1 + *E* − *C*).
4. **Weapon sets.** Set 3 is legal only when the build has "Gain an additional Weapon Set" (`AdditionalWeaponSet`).
5. **Ascendancy points.** At most the milestone's allowance, never more than 8. `isFree` nodes and multiple-choice options cost nothing.
6. **Gates.** Every node listed in a node's `unlockConstraint` is allocated.
7. **Choices.**
   - Each allocated generic attribute node has exactly one choice.
   - Each allocated variant node has one valid effect.
   - A multiple-choice parent has at most one option allocated.
8. **Item-granted nodes** never appear in `tree.nodes`. They are legal only when an equipped item grants them.

Any count limits that exist only in stat text (for example "Select 1 free Weapon Mastery for each Weapon Set") are hand-encoded with a test when that ascendancy is first used.

The validator is cross-checked against the engine on every load: the applied-state report must show no dropped nodes and no point warnings.

### 6.5 Milestone contexts

`profiles/milestones.toml` defines the state a build is evaluated in at each checkpoint. The XML writer applies it, so no evaluation uses PoB2's endgame defaults by accident.

| Milestone | Level | Act | Quest weapon-set points | `resistancePenalty` | Quest rewards on | `enemyIsBoss` |
| :--- | ---: | ---: | ---: | ---: | :--- | :--- |
| `act1` | 16 | 1 | 4 | 0 | Act 1 | Boss |
| `act3` | 40 | 3 | 12 | −20 | Acts 1–3 | Boss |
| `act6` | 62 | 6 | 24 | −50 | Acts 1–6 | Boss |
| `early-maps` | 78 | 6 | 24 | −60 | all | Boss |
| `endgame` | 92 | 6 | 24 | −60 | all | Pinnacle |

- Levels are the player's checkpoints and can be changed. Quest points and penalties are read from `QuestRewards.lua` and `ConfigOptions.lua` at ingest, never typed in.
- Quest rewards with options (for example the Act 2 charm choice) are set from the `BuildSpec`. An unset option stays "None".
- Enemy level is left to PoB2's default, which scales with player level.
- Ascendancy points per milestone default to 0, 2, 4, 6, 8. That schedule is unverified (Q7 in §8).
- Gem level caps and support counts per milestone also live in this file, and are equally unverified until Q7 is answered.

### 6.6 Guardrail audit

`poe2lab audit <spec> [--profile balanced] [--milestone M]` runs six passes. Legality (§6.4) is a precondition, not a pass. Every pass reads only output keys recorded in `tests/fixtures/output_keys.json`; a missing key fails the audit instead of passing.

**Pass 1 — Model coverage**
- Lists every unparsed and partially parsed line on allocated passives and equipped items, from the runtime flags in §2.5.
- A build is marked `engine_unverified` when any `core_mechanics` entity has such a line, or depends on a known engine limit (§2.4, such as more than 3 charms).
- `engine_unverified` builds are reported but never ranked and never used as an optimizer objective.
- Overlay items are evaluated as raw item text through PoB2's parser and are subject to the same check.

**Pass 2 — Honest configuration**
- The baseline is PoB2's default config plus the milestone context.
- Every other config input must be backed by an `uptime_claims` entry whose source gem, passive or item is present and enabled in the build.
- Flask and charm toggles are claims like any other.
- Claims below the profile's uptime threshold are switched off for headline numbers and reported separately as burst numbers.
- Supports and passives whose text carries a condition are listed for review using the index.

**Pass 3 — Starter-gear gate**
- Before target-gear numbers count, the build is re-evaluated in generated starter gear for its milestone.
- `profiles/starter_gear.toml` fixes the item level, affix count, tier band and roll fraction per milestone. Affix values come from `Data/ModItem.lua`.
- Which affixes go on each slot follows the spec's ordered `starter_gear.priorities`, with a fixed budget. The optimizer never chooses them.
- At most one unique is kept, tagged `build_enabler`. It must exist upstream or in the overlay with every line fully parsed.

**Pass 4 — Survivability floors**
- Reads the engine's per-type outputs: `<Type>MaximumHitTaken`, `<Type>Resist`, `<Type>ResistOverCap`, `Missing<Type>Resist`, `TotalEHP`.
- The audit does not hard-code defensive mechanics. Each interaction it relies on (for example chaos damage against energy shield) gets a characterization test in M3 that confirms the engine models it.
- "Capped" means `Missing<Type>Resist == 0`. Resist caps are read from the engine.
- Each result also reports `<Type>MaximumHitTaken / <Type>EnemyDamage` for context.
- Every ailment in the profile's list needs a declared answer (charm, immunity or threshold) that the audit can find in the build.
- Provisional `balanced` floors:

| Milestone | Elemental resists | Chaos resist | Physical max hit | Elemental max hit (lowest) | Chaos max hit | Recovery and ailments |
| :--- | :--- | :--- | ---: | ---: | ---: | :--- |
| `act6` | ≥ 70% | ≥ 0% | 2,500 | 5,000 | 1,800 | Net positive regeneration; flask or leech plan |
| `early-maps` | Capped | ≥ 25% | 4,500 | 10,000 | 3,500 | ≥ 10% of pool per second; freeze and bleed answers |
| `endgame` | Capped, +30% overcap | Capped, or Chaos Inoculation | 8,000 | 20,000 | 8,000 | ≥ 15% of pool per second; stun, freeze, bleed and poison answers |

- These numbers are the player's risk preference carried over from v1. They are not derived from 1.0 data, and PoB2 has no PoE 2 boss presets to calibrate against (§2.4). They are revised from the death log (§6.8).
- `relaxed` raises the endgame floors to 10,000 / 25,000 / 12,000. `active` lowers them to 6,000 / 18,000 / 7,000.

**Pass 5 — Resources**, checked on every weapon set the build uses, through the `weaponSet` override:
- `SpiritUnreserved ≥ 0` and `ManaUnreserved ≥ 0`.
- Attributes meet `ReqStr`, `ReqDex` and `ReqInt`, and PoB2 reports no requirement warning.
- `ManaPerSecondCost` for the declared rotation is covered by `ManaRegenRecovery` plus claimed sources.
- Switching weapon set does not lower `TotalEHP` or `PhysicalMaximumHitTaken` by more than the profile allows (20% in `balanced`).

**Pass 6 — Playability**
- Counts skills by the `role` declared in the spec.
- `balanced` allows at most 2 clear buttons and 4 active combat buttons, and no maintenance loop shorter than 4 seconds.
- `relaxed` allows 2 active buttons. `active` allows 5.

### 6.7 Exporters

**PoB2 share code:** the codec from §6.3. A code must load in desktop PoB2 and in the worker with identical outputs.

**`.build` files (`src/export/`)**
- Serialized in Rust from the `BuildSpec`, following §2.6 exactly. Unknown fields are never emitted.
- Passive `id` is the node's `id` string from `data.json`. Skill and support ids are gem `gameId`s. Inventory ids come from `Data/InventorySlots.lua`.
- Attribute and variant choices are written into the passive's `additional_text`, because the format has no field for them.
- A jewel recommendation is written into its socket passive's `additional_text`.
- Item notes use the short markup tags. Braces in mod text are stripped.
- Reported as warnings, never dropped without notice:
  - Meta gems.
  - Weapon Set 3 passives.
  - Charms beyond the mapped slots.
  - Any id missing from the index.
- **Staging.** Until Q1 in §8 is answered, the exporter writes one file per milestone into `builds/<slug>/export/`. Each is a legal, connected prefix of the final tree for that milestone's budget. If `level_interval` proves usable, staging moves into a single file.
- **Install.** `poe2lab export --install` copies the files to the BuildPlanner directory through `/mnt/c`. The path is discovered from `%USERPROFILE%` and can be set in config. It refuses to create the directory unless `--create` is given.
- **Cross-check.** In tests, passive and skill ids match PoB2's `BuildExportPoE2.BuildTable` for the same build, called with an explicit `selection`.

### 6.8 Co-pilot

**`poe2lab item-eval --build <spec> [--item <file>]`**
- Reads item text from a file, stdin or the Windows clipboard (`powershell.exe Get-Clipboard`).
- Parses it with PoB2's own item parser. `poe2lab` has no item parser.
- Evaluates it against the equipped item in the matching slot as a Tier A delta, on every weapon set.
- Prints DPS, per-type max hit, resists, attributes and Spirit changes, plus any item line the engine did not parse.

**`poe2lab death-log --build <spec>`**
- Appends a structured entry to `builds/<slug>/deaths.jsonl`: damage type, hit or damage over time, source, area modifiers and notes.
- Entry is manual until a real 1.0 Death Recap sample exists as a fixture (Q10).
- Reports which Pass 4 floor the death points at, and feeds threshold revisions.

### 6.9 Mechanics index

`poe2lab ingest` builds `data/poe2.db` from a JSON dump of PoB2's data tables (`lua/dump_gamedata.lua`, run inside the worker runtime), `data.json`, and the overlay.

- `meta(key, value)`: upstream SHAs, overlay hash, ingest time.
- `entities(kind, id, name, scope, json)`: one row per gem, support, unique, base, mod, passive and ascendancy, with the upstream record kept whole. `scope` holds the class for class-overridden passives.
- `passive_edges(from_id, to_id)`: the graph from §6.4.
- `coverage(kind, id, line, status)`: `full`, `partial` or `none` per stat line.
- `search_fts`: FTS5 over name, tags and stat text.

Typed columns and views are added only when a query needs them. The overlay adds entries that upstream lacks, each with `source_url` and `verified_on`. An upstream entry replaces its overlay entry when it appears.

Commands: `poe2lab query <text> [--kind …] --json`, `poe2lab node <id-or-name> --json`.

### 6.10 Tree solver and optimizer

All stages produce trees that pass §6.4, score candidates with the engine, and are seeded and reproducible.

1. **Ascendancy.** Taken from the spec, or enumerated. The space is small: 8 points plus choice nodes.
2. **Backbone.** A minimum-point connected tree over the spec's required nodes, by the Kou–Markowsky–Berman Steiner heuristic.
3. **Greedy fill.**
   - Candidates are path bundles: a target notable, keystone or socket plus the nodes needed to reach it.
   - Each is scored by gain per point with a Tier A delta. When a bundle targets an empty jewel socket, evaluate it jointly with a fixed benchmark rare jewel from `profiles/starter_gear.toml` slotted into that socket (`repSlotName`/`repItem`, or a Tier B change if PoB2 requires the socket to be allocated first) so sockets do not score zero.
   - The best is taken until the budget is spent. Ties break on node id.
4. **Attributes.** Generic attribute choices are assigned to meet gem and gear requirements first, then to the best remaining gain.
5. **Weapon-set split.** Leaf branches move into weapon sets when the skills bound to each set gain from it, within the per-set cap.
6. **Anoint.** The best unallocated notable with a `recipe` is proposed as the amulet anoint.
7. **Local search.** Simulated annealing over swap, prune and weapon-set moves is built only if it beats stage 3 by a set margin on fixtures at equal points.

**Objective.** A candidate is feasible when the audit passes. Among feasible candidates, maximize `FullDPS` of the groups with role `boss` in the endgame context, subject to the `clear_primary` group meeting the spec's `objective.clear_dps_floor` with `enemyIsBoss = "None"`. PoB2 has no clear-speed model, and none is invented here.

**Also in this module**
- **Support ranker.** For one socket group, tries every support the engine accepts as a Tier B change and reports DPS, Spirit and attribute changes.
- **Sensitivity report.** Evaluates fixed test items (for example +100 armour, or +1 skill level) as Tier A deltas to guide gear priorities.

A worker pool is added here only if one worker makes a full optimization run slower than the player will tolerate. Batches stay synchronous if it is.

**M5.3 measured single-worker wall-clock benchmarks & entry-criteria gates** *(measured 2026-12-12 on `--release`, pinned §2 upstream, 1 persistent LuaJIT worker via `cargo test --release --test milestone5_tests bench_single_worker -- --ignored --nocapture`)*:

| Workload (1 persistent worker, boot 2.0 s / 303 MB RSS) | Points / scope | Greedy | Attrs | WS split | Anoint | Audit | Total wall | Peak RSS |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `optimize` Act 6 Warrior (verified, default unbounded `bundle<=10`) | 61 Set-0 pts (12 steps, 2,297 Tier A, 15 Tier C) | 20.3 s | 1.9 s | 0.3 s | 5.7 s | 1.7 s | **30.4 s** | 819 MB |
| `optimize` Lv92 Endgame Shadow Dual-WS (`bundle<=8, cands<=60`) | 98/115 pts (22 steps, 2,585 Tier A, 3 WS moves) | 43.1 s | 8.7 s | 7.3 s | 11.7 s | 2.4 s | **73.9 s** | 925 MB |
| `optimize` Lv92 Endgame Shadow Dual-WS (default unbounded `bundle<=10`) | 96/115 pts (18 steps, 9,857 Tier A, 3 WS moves) | 99.5 s | 5.5 s | 4.6 s | 10.9 s | 1.3 s | **122.4 s** | 924 MB |
| `supports` Lv92 Shadow Fireball (full compatible scan) | 227 compatible (225 Tier B evaluated, 2 PoB2 errors recovered) | — | — | — | — | — | **22.2 s** | ~925 MB |
| `sensitivity` Lv92 Shadow (all 20 default probes) | 20 Tier A probes (100% parsed) | — | — | — | — | — | **0.66 s** | ~925 MB |

- **Worker-pool gate — NOT TRIGGERED.** Entry criterion: single-worker full optimization exceeds **180 s** *after* exhausting single-worker §2.2 IPC key projection. Full verified Act 6 optimization completes in **30.4 s**, capped Level 92 dual-WS endgame optimization in **73.9 s**, unbounded Level 92 endgame in **122.4 s**, full 227-support scan in **22.2 s**, and 20-probe sensitivity in **0.66 s**. Peak worker RSS reaches **819–925 MB** (`Launch.lua:20` GC pause=400), so spawning a 4-worker pool would add ~3 GB RAM without being needed; if future Level 95+ unbounded runs require faster throughput, key-projecting Tier A delta IPC (§2.2) recovers ~3–4× headroom on one worker first.
- **Stage 7 Local search (SA) gate — NOT TRIGGERED.** Entry criterion: equal-point prune+swap SA beats Stage 3 greedy fill by **≥ 5.0% Boss `FullDPS`** at equal/better feasibility on fixtures. A 20-iteration equal-point prune+swap SA probe over Stage 3 produced **+0.00% Boss `FullDPS`** on Act 6 Warrior (`3,963.2 -> 3,963.2`, 0 improvements, +24.9 s wall) and **+0.00% Boss `FullDPS`** on Lv92 Endgame Shadow (`1,627.6 -> 1,627.6`, barrier `2.266 -> 2.106` still infeasible from gear floors, +54.1 s wall). Seeded `--exploration-noise` multi-starts already cover local-optimum exploration when wanted; SA is not built.

### 6.11 Discovery aids and MCP

- **Synergy queries.** Saved index queries that pair enablers and payoffs by shared tags and stat text, restricted to entities with full coverage unless asked otherwise. A hand-built mechanic vocabulary is deferred until these queries prove too weak.
- **Radar.** Optional `poe.ninja` client for build rarity and unique prices. The PoE 2 1.0 API shape is unverified (Q11).
- **MCP.** `poe2lab mcp` exposes the library functions over stdio.

### 6.12 Multi-character profiles, live snapshots & clipboard watch (Milestone 8)

To support playing and theorycrafting multiple characters concurrently without passing explicit build paths on every command:

- **Character workspaces (`builds/<slug>/`):**
  - Slugs are validated with strict filename-safe rules (`[a-z0-9_-]+`, rejecting `.`/`..`/Windows reserved names).
  - Each character folder contains:
    - `character.toml` (`schema_version = 1`): `slug`, `display_name`, `class`, `ascendancy` (optional), `league`, `current_level`, `current_milestone`, `guardrail_profile`, `active_spec` (relative filename, e.g. `"spec.toml"` or `"live.toml"`), `tags`, `notes`, `archived`, `created_at`, `updated_at`.
    - `spec.toml` (planned target `BuildSpec`) + optional `spec.<milestone>.toml` overrides.
    - `live.toml` (latest imported in-game character `BuildSpec`) + `snapshots/<timestamp>_<id>.toml` and `snapshots/index.jsonl`.
    - `deaths.jsonl` (§6.8) and `loot_evals.jsonl` (recent evaluated items from `poe2lab watch` and UI item-eval).
    - `export/` (§6.7 `.build` & share-code output).
  - **Active character resolution:** explicit `--char <slug>` > `POE2LAB_CHAR` env var > `builds/.active` file. When `--char` (or active character) is used without an explicit `<spec>` path, commands resolve to `builds/<slug>/<active_spec>` and default `--milestone` / `--profile` from `character.toml`.
- **Commands:**
  - `poe2lab char new|list|use|show|update|archive`
  - `poe2lab snapshot save [--char <slug>] [--from <spec|xml|code> | --clipboard] [--note "..."]`
  - `poe2lab snapshot list [--char <slug>]`
  - `poe2lab snapshot diff [--char <slug>] [--from <live|planned|snapshot-id|path>] [--to <planned|live|snapshot-id|path>] [--milestone M]` — evaluates both builds via `PobSupervisor` and diffs headline DPS/EHP/Max Hit/Spirit/Mana, added/removed passives (resolved via `PassiveGraph`), gems, and equipped slots.
  - `poe2lab watch [--char <slug>] [--interval-ms 400] [--once] [--from-dir <dir>] [--slot <slot>]` — polls Windows clipboard (or fixture directory for offline tests), deduplicates consecutive identical strings, detects PoE 2 item clipboard headers (`Item Class:` / `Rarity:`), runs Tier A `item_eval` on the persistent worker, emits an `upgrade` / `sidegrade` / `downgrade` / `warning` verdict, and appends a `LootEvalRecord` to `builds/<slug>/loot_evals.jsonl`.
  - Wire `--char <slug>` (with active-character fallback) into `eval`, `check-tree`, `audit`, `export`, `item-eval`, `death-log`, `solve-tree`, `optimize`, `supports`, `sensitivity`, and add MCP tools `character_list`, `character_show`, `character_use`, `snapshot_diff`.

### 6.13 Interactive local viewer & visual skill-tree workbench (Milestone 9)

- **Runtime & security:** `poe2lab ui [--port 3737] [--char <slug>] [--open] [--export-html <path>]` serves a zero-bundler static frontend (`web/`) from a loopback-only (`127.0.0.1:<port>`) Rust HTTP server (`axum` + `tokio`) backed by a persistent `PobSupervisor`, `PassiveGraph`, and `IndexDb`.
- **Frozen JSON REST API contract** (shared by frontend `M9.1` and backend `M9.2`):
  - `GET /api/health` → `{ ok, pob2_rev, skilltree_rev, active_character, server_version }`
  - `GET /api/characters` → `{ active_slug, characters: CharacterSummary[] }`
  - `POST /api/characters` → creates character (`{ slug, display_name?, class, ascendancy?, current_level?, current_milestone?, guardrail_profile? }`)
  - `POST /api/characters/active` → `{ slug }` → updates `builds/.active`
  - `PATCH /api/characters/:slug` → updates character metadata (`display_name`, `ascendancy`, `current_level`, `current_milestone`, `guardrail_profile`, `active_spec`, `notes`)
  - `GET /api/tree/geometry?class=<Class>&ascendancy=<Asc>` → `{ tree_version, class, ascendancy, class_start_node_id, ascendancy_start_node_id, bounds: { min_x, min_y, max_x, max_y }, nodes: [{ id, string_id, name, x, y, kind, ascendancy_id, stats, unlock_constraints, anoint_recipe, coverage, variant_effects }], edges: [{ from, to, orbit, orbit_x, orbit_y }] }` with class/ascendancy `overridePairs` applied (`kind` in `"class_start" | "asc_start" | "small" | "notable" | "keystone" | "jewel" | "attribute" | "variant" | "choice" | "choice_option"`, `coverage` in `"full" | "partial" | "none"`).
  - `GET /api/characters/:slug/overview?spec=planned|live&milestone=<M>` → `{ character, spec_source, milestone, spec, tree_state: { set0, weapon_set_1, weapon_set_2, weapon_set_3, ascendancy, anointed, attributes, variants, allocation_order }, live_tree_diff: { only_in_planned, only_in_live } | null, staged_milestones: [{ milestone, level, set0, ascendancy, point_count }], eval: { headline: { full_dps, total_dps, combined_dps, life, energy_shield, mana, total_ehp, phys_max_hit, fire_max_hit, cold_max_hit, lightning_max_hit, chaos_max_hit, fire_res, cold_res, lightning_res, chaos_res, spirit_unreserved, mana_unreserved, mana_regen, life_regen, str, dex, int, crit_chance, crit_multi }, raw_outputs, warnings }, audit, deaths, loot_evals }`.
  - `POST /api/characters/:slug/eval-preview` → body `{ add_nodes: [{ id, weapon_set, attribute? }], remove_nodes: [id], milestone? }` → validates legality via `validate_tree` + evaluates Tier A `delta`, returning `{ legal, violations, points_delta, deltas: { full_dps, full_dps_pct, total_ehp, total_ehp_pct, phys_max_hit, fire_max_hit, cold_max_hit, lightning_max_hit, chaos_max_hit, life, energy_shield, spirit_unreserved, mana_unreserved } }`.
  - `POST /api/characters/:slug/tree/save` → body `{ set0, weapon_set_1, weapon_set_2, weapon_set_3, attributes, variants, milestone? }` → validates via `validate_tree` (HTTP 422 with `violations` if illegal), writes `spec.toml`, returns updated overview.
  - `POST /api/characters/:slug/item-eval` → body `{ raw_text, slot? }` → evaluates item via `PobSupervisor`, logs to `loot_evals.jsonl`, returns `ItemEvalReport` + `verdict`.
  - `POST /api/characters/:slug/supports` → body `{ group_index?, top? }` → runs Support Ranker.
  - `POST /api/characters/:slug/sensitivity` → body `{}` → runs Affix Sensitivity probes.
  - `POST /api/characters/:slug/export` → body `{ install?, create_dir? }` → returns `{ share_code, files, installed_paths, warnings }`.
  - `POST /api/characters/:slug/deaths` → body `{ damage_type, kind, source, area_mods?, notes? }` → appends death record & returns updated floor analysis.
  - `GET /api/search?q=<text>&kind=<optional>&limit=<20>` → FTS5 index query results.
  - `GET /api/synergy?mechanic=<term>&include_unverified=<bool>&limit=<20>` → saved synergy query results.
- **Offline HTML snapshot:** `poe2lab ui --export-html <out.html> [--char <slug>]` inlines `web/` assets plus `window.__POE2LAB_BOOTSTRAP__` (`{ offline: true, characters, active_slug, geometry, overview }`) into a single self-contained HTML file. The frontend checks `window.__POE2LAB_BOOTSTRAP__` first, falling back to live `/api/*` calls (or `web/mock_fixture.json` when `?demo=1`).

---

## 7. Milestones and Acceptance Criteria

### Milestone 0 — Runtime, lock, doctor
- **Deliverables:**
  - Cargo scaffold, and `.gitignore` entries for `/target/` and `.runtime/`.
  - `vendor.lock` and a `sync-upstream.sh` that honours it.
  - `setup-luajit.sh`.
  - `poe2lab doctor`.
  - README and `AGENTS.md` runtime notes that replace `apt install luajit`.
- **Player task (does not block M1):** load three hand-written `.build` files from `tests/fixtures/build_spike/` in game and record the answers to Q1–Q5.
- **Done when:** `setup-luajit.sh` passes its smoke tests, and `cargo run -- doctor --json` reports healthy with a clean vendor tree.

### Milestone 1 — Bridge, BuildSpec, eval
- **Deliverables:**
  - `lua/pob2_worker.lua` with the protocol in §6.2.
  - `src/pob/` supervisor.
  - `src/buildspec/` schema, XML writer and share-code codec.
  - `poe2lab eval <spec|xml|code> [--milestone M] --json`.
  - `poe2lab regress`.
- **Done when:**
  - **Parity.** For each fixture XML saved by desktop PoB2 at the locked commit, worker outputs equal the `PlayerStat` values embedded in the file to 6 significant figures. A fixture saved by any other PoB2 version is a regression reference only, since the release build trails `dev`.
  - **Round trip.** §6.3 holds on every fixture.
  - **Echo.** Each silent failure in §2.4 that a load can trigger returns `APPLIED_STATE_MISMATCH`.
  - **Determinism.** A fresh worker and one that has run 1,000 unrelated evaluations return identical outputs. Tier A equals Tier C on a sample of candidates that includes weapon-set passives.
  - **Recovery.** A forced Lua error poisons the worker, and the next request succeeds on a new one.
  - `output_keys.json` is recorded and §2.2 is re-measured on a real fixture.

### Milestone 2 — Mechanics index
- **Deliverables:** `lua/dump_gamedata.lua`, `src/ingest/`, `src/db/`, a starter overlay, `poe2lab ingest`, `query`, `node`.
- **Done when:**
  - Ingest is reproducible from the locked pins.
  - Counts match §2.3 (including `passive_edges` matching the cleaned graph).
  - Coverage rows agree with the worker's runtime flags on a sample.
  - FTS queries return the expected entities for a fixed query list.

### Milestone 3 — Tree model, legality, audit
- **Deliverables:**
  - `src/tree/` graph and validator, with `poe2lab check-tree`.
  - `profiles/*.toml` (with quest points, penalties and starter-gear mod values sourced from the M2 index).
  - `src/guardrails/` with all six passes, and `poe2lab audit`.
- **Done when:**
  - The graph invariant in §6.4 holds.
  - On randomly generated trees, validator-legal trees load with nothing dropped and no point warnings.
  - Planted faults are each rejected by the validator: disconnected node, wrong weapon-set path, overspend, Set 3 without the grant, unassigned attribute node.
  - The audit catches each planted cheat: unclaimed config toggle, negative Spirit, unmet attribute, glass cannon below floors, six-button rotation, a core mechanic on an unparsed line.
  - Fixture trees for a Shadow and a Duelist pass, including one with three weapon sets.

### Milestone 4 — Export and co-pilot
- **Deliverables:** share-code export, the `.build` serializer with `--install`, `poe2lab item-eval`, `poe2lab death-log`.
- **Done when:**
  - Share codes round-trip through desktop PoB2 with identical outputs.
  - `.build` files validate against the §2.6 schema and load in game.
  - Ids match PoB2's exporter on fixtures.
  - `item-eval` reproduces desktop PoB2's comparison on fixture items copied from the 1.0 client.

### Milestone 5 — Tree solver and optimizer
- **Deliverables:** Steiner backbone, greedy fill, attribute assignment, weapon-set split, anoint proposal, support ranker, sensitivity report; `poe2lab solve-tree`, `optimize`, `supports`, `sensitivity`.
- **Done when:**
  - From a spec with required nodes, `optimize` returns the same legal tree for the same seed.
  - That tree passes the audit in starter and target gear.
  - It beats the backbone-only tree on the objective at equal points.
  - Local search and a worker pool are built only if their entry criteria in §6.10 are met.

### Milestone 6 — Discovery aids and MCP
- **Deliverables:** synergy queries, optional radar, `poe2lab mcp`.
- **Done when:** every id a synergy query returns resolves in the index, and MCP tools return the same JSON as the CLI.

### Milestone 7 — Build discovery and handoff
- Refine the player's archetype preferences.
- Take three original concepts through spec, audit and optimization.
- Export the winner as a share code and `.build` files, then move to co-pilot use.

### Milestone 8 — Multi-character profiles, snapshots & clipboard watch
- **Deliverables:** `src/character/` (`CharacterProfile`, `builds/<slug>/` store, active-character resolver, snapshot save/diff), `src/copilot/watch.rs` (`poe2lab watch` + `loot_evals.jsonl`), `poe2lab char` / `snapshot` / `watch` CLI commands, `--char` support across existing CLI commands & MCP.
- **Done when:** multiple isolated character profiles (`witch-cannon`, `shadow-test`, etc.) coexist cleanly under `builds/<slug>/`, active-character resolution works across CLI & MCP, `snapshot diff` matches live PoB2 deltas, and `watch` evaluates fixture drop files deterministically and logs verdicts to `loot_evals.jsonl`.

### Milestone 9 — Interactive local viewer & visual skill-tree workbench
- **Deliverables:** Zero-bundler `web/` HTML5 Canvas interactive skill-tree viewer + multi-panel workbench (`M9.1`), loopback-only `poe2lab ui` Rust HTTP server (`127.0.0.1:<port>`) with 1.0 tree geometry extraction, millisecond Tier A what-if node previews, `--open`, and `--export-html` (`M9.2`).
- **Done when:** frontend unit/contract tests pass via `node --test`, backend serves all 5,422 nodes + curved orbital edges with class/ascendancy `overridePairs`, what-if `/eval-preview` matches `poe2lab eval`, profile switching & tree saving enforce 8-rule legality, and `--export-html` emits a valid self-contained offline viewer.

---

## 8. Open Questions

| # | Question | Resolved by |
| :--- | :--- | :--- |
| Q1 | How does the game interpret `level_interval`, and can one file stage a whole progression? | M0 player task |
| Q2 | For class-overridden start nodes, does `.build` want the base id (`attack_speed25`) or the class id (`shadow_class_start1`)? PoB2 emits the base id. | M0 player task |
| Q3 | Can a third weapon set be shown at all, given `weapon_set` is documented as 0–2? | M0 player task |
| Q4 | Does one unknown id invalidate a whole `.build` file, and is the class-start entry PoB2 emits needed? | M0 player task |
| Q5 | Can quest weapon-set points be spent as ordinary passive points, as PoB2's budget rule allows? | M0 player task |
| Q6 | How many charm slots does 1.0 allow? The engine caps at 3; the brief says up to 6. | Patch notes or poe2db; upstream issue if they differ |
| Q7 | What are the ascendancy point schedule, gem level caps and support socket counts by level or act? | Patch notes or poe2db, before M3 |
| Q8 | What runtime signal gives coverage for gem and support stat lines? | **Resolved in M1.** Mirrors `Classes/GemTooltip.lua:17` and `Modules/CalcActiveSkill.lua:88`: for each enabled gem/support `statSet`, call `calcLib.buildSkillInstanceStats(displayInstance, grantedEffect, statSet, useAltGemQualityStats)` and `build.data.describeStats(stats, statSet.statDescriptionScope)` (returning `descriptions, lineMap`), then check read-only whether `rawget(statSet.statMap, stat) ~= nil or build.data.skillStatMap[stat] ~= nil`. Any described line without a mapping is ignored by `mergeStatSet` and reported in `coverage.gems[*].unsupported_lines` by `lua/pob2_worker.lua`. |
| Q9 | Does PoB2's item parser accept 1.0 clipboard text unchanged? | M4 fixtures |
| Q10 | What does a 1.0 Death Recap contain, and can it be copied as text? | M4 fixture |
| Q11 | What is the `poe.ninja` PoE 2 1.0 API shape? | M6 |
| Q12 | Where is the BuildPlanner directory on this machine? It was not under `Documents` on 2026-12-11. | M0 `doctor` |
| Q13 | Can timeless jewels be evaluated headless? Their lookup tables are not in the checkout, and loading them goes through `Inflate` (`DataLegionLookUpTableHelper.lua:61–64`). Until answered, a build that uses one is `engine_unverified`. | When a concept first needs one |
