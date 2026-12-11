# Project Brief & Initial Tooling Spec Draft

*Captured: 2026-12-11 (Path of Exile 2 v1.0 launch day — Conquerors of Wraeclast)*

## 1. Objective
Build a robust, agent-friendly local toolkit that lets us discover, simulate, optimize, export, and iteratively tune a **genuinely original, viable custom PoE 2 1.0 build** (Softcore Trade) — avoiding both LLM hallucination and Mobalytics/Maxroll meta cloning.

Core philosophy: **LLM as creative build architect; live 1.0 game data + headless Path of Building 2 + graph solvers as the ground-truth physics engine.**

---

## 2. Verified 1.0 Data Sources & Ecosystem (as of 2026-12-11)

### Primary Upstream Data (Synced by `scripts/sync-upstream.sh`)
| Source | URL | Branch / Tag | Purpose |
| :--- | :--- | :--- | :--- |
| **PathOfBuilding-PoE2** | `https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2` | `dev` (latest 1.0 fixes; `v0.25.0` on `master`) | Full 1.0 Lua data tables (`src/Data/`, `src/TreeData/1_0/`) + actual calculation engine (`src/HeadlessWrapper.lua`, `src/Modules/Calc*.lua`). Actively receiving launch-day hotfixes. |
| **GGG Skilltree Export** | `https://github.com/grindinggear/poe2-skilltree-export` | `main` / tag `1.0.0` | Official passive skill tree `data.json` (nodes, coordinates, graph edges, ascendancies, Jewel sockets). |

### Reference Open-Source Agent Tooling (Inspect Before Rebuilding!)
Before writing everything from scratch, evaluate how much to reuse, fork, or learn from:
- **`lifan-builds/poe2brain`** (`https://github.com/lifan-builds/poe2brain`) — Python/`uv`, updated **2026-12-11** for 1.0! Claims 45+ CLI/MCP tools including headless LuaJIT PoB2 evaluation, Trade2 upgrade search, crafting EV, loot filter generation, and sleeper-build analysis. **High priority to audit during spec phase.**
- **`zgrummons/pob2-mcp`** (`https://github.com/zgrummons/pob2-mcp`) — Compact reference implementation of an MCP server bridging to `PathOfBuilding-PoE2` via a headless LuaJIT `api-stdio` JSON-RPC bridge (last updated 2026-07-06; good architectural reference even if pre-1.0).

### Supplemental Live Web Sources
- **`poe2db.tw`** — Launch-day datamine fallback for any 1.0 skill/unique/mod that lags behind PoB2 by 24–72h.
- **`poe.ninja`** — Post-weekend **Anti-Meta Radar** (verify our skill/ascendancy/unique combo is rare) + **Budget Radar** (ensure build-enabling uniques aren't 50-divine chase items).
- **Official PoE 2 `.build` Format** — Native in-game Build Planner JSON files dropped into `BuildPlanner/` (`Documents/My Games/Path of Exile 2/BuildPlanner/` on Windows, or Proton compatdata path on Linux/SteamOS). Root `Build` object supports `name`, `author`, `link`, `description`, `ascendancy`, `passives`, `skills`, `inventory_slots`.

---

## 3. Notable 1.0 Patch Delta (Prime Territory for Original Builds)
Key 1.0 shifts worth explicitly indexing and mining for novel synergies:
- **2 New Classes:** **Shadow** (*Assassin* / *Infiltrator*; daggers, traps, **Stealth** mechanic) and **Duelist** (*Knight* / *Master at Arms*; swords, dual-wield/2H).
- **Passive Tree Overhaul:** Generic *Critical Strike Chance* largely stripped from the tree; **Jewels moved behind Notables** (far more accessible); free respec structure.
- **Ailments:** **Bleed** hits ~2× harder; Poison standardized to 4s; Ignite standardized to 5s.
- **Flasks & Charms:** Up to **6 Charm slots**; flask/charm passive nodes buffed ~2–2.5×.
- **Spell Scaling Shift:** `+Spell Gem Levels` dialed back on weapons (Staves max +4, Wands +3, Foci +1) — shifting caster scaling away from pure `+gem level` stat sticks.
- **Uniques:** 40+ brand-new uniques and 70+ heavily reworked uniques.
- **QoL:** In-game **Death Recap** (great data feed for our live co-pilot loop!).

---

## 4. Proposed Tooling Architecture (5 Modules to Spec Out)

1. **Data Ingestion & Local Mechanics DB (`src/ingest/`)**
   - Parse `vendor/PathOfBuilding-PoE2/src/Data/` + `src/TreeData/1_0/` + `vendor/poe2-skilltree-export/data.json` into a clean local **SQLite + FTS5** database (`data/poe2.db`).
   - Normalize tables for: `skills`, `supports`, `uniques`, `passives` (with graph edges + Jewel proximity), `ascendancies`, `item_mods`, and `tags/mechanics`.
   - Include a lightweight `poe2db` override/overlay file for Day-1 edge cases not yet in PoB2.

2. **Headless PoB2 Simulation Bridge (`src/pob/`)**
   - Persistent `luajit` worker running `HeadlessWrapper.lua` over JSON-lines stdio (or reusing/wrapping `poe2brain` / `pob2-mcp`'s bridge if clean & 1.0-compatible).
   - Capabilities: load/create build XML, set class/ascendancy/level, allocate main + Weapon Set I/II passives, configure skills/supports/items/config flags, return structured calculation output (DPS, full-DPS, Hit Pool/EHP, Phys/Ele/Chaos Max Hit, Spirit used/available, Mana cost/s vs regen, Attribute deficits, Crit/Ailment stats).
   - **Guardrail Validator:** automated audit layer that flags PoB-warrior cheats (unfunded charges/ailments, negative Spirit, unmet attributes, unrealistic gear tiers, missed survivability floor).

3. **Synergy Discovery & Concept Generator (`src/synergy/`)**
   - Query tools over `poe2.db` to surface **2- and 3-piece mechanical loops** (*Enabler → Trigger/Conversion → Payoff → Defense*), especially targeting the 1.0 delta (reworked uniques, new Shadow/Duelist nodes, Charm loops, Bleed scaling, Weapon Set I/II dual-tree tricks).
   - Optional `poe.ninja` scraper/client to score "meta saturation" and unique pricing in Softcore Trade.

4. **Passive Tree Graph Solver & Build Optimizer (`src/optimizer/`)**
   - Given target Keystones/Notables + starting class + point budget (and optional Weapon Set I/II point split):
     - Shortest valid connected pathing (Steiner-tree heuristic on the 1.0 passive graph).
     - Iterative local search / simulated annealing scored directly by headless PoB2 under our hard survivability & resource constraints.
     - Support-gem & item-affix sensitivity analyzer (*"which single support swap or stat roll gives the biggest real gain?"*).

5. **Exporters & Live Gameplay Co-Pilot (`src/export/`, `src/copilot/`)**
   - Export valid **PoB2 share codes** (compressed XML) for visual inspection in desktop PoB2.
   - Export native **PoE 2 `.build` JSON files** directly for the in-game Build Planner, with staged milestones (*Campaign Acts 1–6 → Early Maps → Endgame*).
   - Live co-pilot helpers: parse in-game `Ctrl+C` item text to compare upgrades against your current character in headless PoB2; structured Death Recap log template for defensive tuning.

---

## 5. Local Machine Audit (Verified 2026-12-11)
- **Available:** `python3` (3.15.3 via `mise`), `uv` (0.13.14), `node` (v26.15.0), `npm` (11.21.3), `cargo`, `go`, `git` (2.53.0), `gh`, `sqlite3`, `jq`, `curl`.
- **Missing:** `luajit` (`apt-cache` shows `luajit 2.1.0+openresty20251030-1` ready via `sudo apt install luajit`; PoB2 also ships a `Dockerfile` as a fallback).

---

## 6. Open Decisions for the Detailed Spec Session
1. **Build vs. Reuse:** Audit `lifan-builds/poe2brain` (just updated today!) and `zgrummons/pob2-mcp`. Should we wrap/integrate `poe2brain` as a core dependency/MCP server and build only the missing custom pieces (synergy miner, constrained tree optimizer, `.build` exporter), or keep a lean self-contained Python+LuaJIT stack?
2. **Interface Shape:** CLI-first (`uv run poe2lab ...`), local MCP server for agent tool calls, or both sharing a single Python library?
3. **LuaJIT Runtime:** Install native `luajit` via `apt`, or run headless PoB2 in Docker?
4. **Guardrail Defaults:** Lock in starter-gear template rules, EHP/Max Hit floors for Act 6 / Early Maps / Pinnacle, and max button/rotation complexity.
5. **In-Game `.build` Target Path:** Confirm whether PoE 2 is played on this Linux box (Steam/Proton) or a separate Windows machine, and verify exact v1.0 `.build` JSON schema fields (`BuildPassive`, `BuildSkill`, `BuildInventorySlot`).
