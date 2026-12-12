# poe2-build-lab

An AI-assisted, ground-truth-verified build-crafting lab for **Path of Exile 2 (v1.0 — Conquerors of Wraeclast)**.

The goal: design a genuinely original, non-meta custom PoE 2 1.0 build that **actually works** from Act 1 through endgame — by pairing LLM architectural creativity with pinned 1.0 game data, a headless Path of Building 2 (`LuaJIT`) calculation engine, Rust passive-tree legality/optimization tooling, and native in-game `.build` exports.

## Quickstart

1. **Sync pinned 1.0 upstream repos into `vendor/` (gitignored):**
   ```bash
   ./scripts/sync-upstream.sh
   ```
   *(Pass `--update` to intentionally bump `vendor.lock` to the latest `PathOfBuilding-PoE2` `dev` and `poe2-skilltree-export` commits.)*

2. **Compile the pinned headless LuaJIT + `lua-utf8.so` runtime into `.runtime/` (gitignored, no `sudo`):**
   ```bash
   ./scripts/setup-luajit.sh
   ```
   *(PoB2 1.0 uses LuaJIT v3.0 syntax extensions (`+=`, `..=`, `continue`, `?.`) and native `lua-utf8.so`; distro `apt install luajit` packages will not run PoB2 1.0.)*

3. **Verify the full toolchain with `poe2lab doctor`:**
   ```bash
   cargo run -- doctor
   cargo run -- doctor --json
   ```

4. **Read the project docs:**
   - [docs/SPEC.md](docs/SPEC.md) — empirically verified architecture, module specs, and phased milestones.
   - [docs/BRIEF.md](docs/BRIEF.md) — initial launch-day brainstorm and context.
   - [AGENTS.md](AGENTS.md) — rules and guardrails for AI agents working in this repository.

## Repository Layout

```text
poe2-build-lab/
├── Cargo.toml                # Rust crate: poe2lab (library + CLI)
├── vendor.lock               # Pinned SHAs for PoB2, skilltree export, LuaJIT, and luautf8
├── AGENTS.md                 # Persistent instructions & guardrails for coding/build agents
├── README.md                 # Project overview & quickstart
├── docs/
│   ├── BRIEF.md              # Initial brainstorm and verified 1.0 sources
│   └── SPEC.md               # Technical specification & phased implementation plan
├── scripts/
│   ├── sync-upstream.sh      # Checks out pinned SHAs from vendor.lock (--update to bump)
│   └── setup-luajit.sh       # Compiles pinned LuaJIT + lua-utf8.so into .runtime/ & smoke-tests PoB2
├── lua/
│   └── pob2_worker.lua       # Persistent headless JSON-lines PoB2 bridge
├── src/                      # Rust library & CLI (config, pob, doctor, ...)
├── tests/                    # Integration tests & M0 .build spike fixtures
├── builds/                   # BuildSpecs, death logs, and exported PoB2/.build packs
├── .runtime/                 # (gitignored) Compiled luajit + lua-utf8.so + manifest.json
├── data/                     # (gitignored) Generated SQLite index & caches
└── vendor/                   # (gitignored) Upstream PoB2 & GGG skilltree repos
```
