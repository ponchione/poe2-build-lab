# AGENTS.md — poe2-build-lab

You are collaborating on **poe2-build-lab**, a custom build-crafting toolkit and workbench for **Path of Exile 2 v1.0 (*Conquerors of Wraeclast*, released 2026-12-11)**.

## Mission
1. **First:** Design and build robust, verifiable local build-crafting tooling.
2. **Second:** Use that tooling to discover, simulate, optimize, and export a **truly custom, non-meta PoE 2 1.0 build** that plays smoothly from campaign (Acts 1–6) through endgame.
3. **Third:** Act as a live co-pilot once gameplay starts (analyzing dropped items, live PoB2 snapshots, and 1.0 Death Recaps).

## Non-Negotiable Ground-Truth Rules
- **Never rely on pre-training memory for PoE 2 1.0 numbers, gem tags, passive nodes, or item mods.** Always inspect local 1.0 upstream files in `vendor/` (synced via `./scripts/sync-upstream.sh`) or check live `poe2db.tw` / 1.0 patch notes.
- **No hand-waved DPS/EHP math.** Every build comparison, gem link ranking, and tree tweak must be verified by running the actual `PathOfBuilding-PoE2` calculation engine headlessly.
- **Enforce Anti-PoB-Warrior guardrails** on every evaluated build:
  - **Honest uptime:** Never enable conditional buffs/debuffs (Charges, Shock, Wither, Stealth, Exposure, etc.) without a verified in-build generator/uptime source.
  - **Starter-tier viability first:** Must pass DPS and survivability thresholds on realistic early-map / campaign-end rares (not mirror-tier 6-T1 gear).
  - **Hard survivability floor:** Enforce Phys / Elemental / Chaos Max Hit, recovery (leech/regen/recoup/flasks/charms), and stun/ailment answers *before* chasing extra DPS.
  - **Strict resource compliance:** Respect Spirit budget, Mana cost/sec vs. sustain, and Attribute requirements.
  - **Playability / clunk budget:** Respect the user's button-count and rotation comfort; never optimize into a miserable piano combo.
- **Originality over meta cloning:** Aim for under-explored 1.0 synergies (1.0 patch delta, reworked/new uniques, cross-class interactions, Weapon Set I/II splits, Charm engines, Bleed/ailment tech) rather than copying Mobalytics/Maxroll templates. Cross-check rarity and unique affordability on `poe.ninja` once ladder data populates.

## Player Context (Current Defaults — Refine Before Locking a Build)
- **League Mode:** Softcore Trade (*Conquerors of Wraeclast*) — no Hardcore, no SSF.
- **Playstyle History:** Typically enjoys sorcerers/spellcasters; recently played and liked a vines Druid build. Open to almost anything, and intrigued by the two new 1.0 classes (**Shadow** and **Duelist**). Class/archetype choice is intentionally deferred until tooling is in place.
- **Priority Right Now:** Spec out and build the tooling thoroughly while launch queues/stability settle.

## Local Environment Notes
- Core stack: Rust (`cargo` / `rustc 1.100.1`, Edition 2024) + pinned headless `LuaJIT` + `lua-utf8.so` compiled into `.runtime/` via `./scripts/setup-luajit.sh` (do **not** use `apt install luajit` — PoB2 1.0 requires LuaJIT commit `2460b3ff` syntax extensions `+=`/`..=`/`continue`/`?.` plus `lua-utf8.so`).
- Upstream SHAs are pinned in `vendor.lock` and managed by `./scripts/sync-upstream.sh` (`--update` for explicit bumps). Always verify workspace health with `cargo run -- doctor --json`.
- Keep upstream clones (`vendor/`), compiled runtime (`.runtime/`), Rust build artifacts (`/target/`), and generated indexes/caches (`data/`, `*.db`) gitignored and reproducible via scripts.
- Runs on WSL2 with Windows Steam client interop (`powershell.exe`, `clip.exe`, `/mnt/c`).
