# poe2-build-lab

An AI-assisted, ground-truth-verified build-crafting lab for **Path of Exile 2 (v1.0 — Conquerors of Wraeclast)**.

The goal: design a genuinely original, non-meta custom PoE 2 1.0 build that **actually works** from Act 1 through endgame — by pairing LLM architectural creativity with real 1.0 game data, a headless Path of Building 2 (`LuaJIT`) calculation engine, passive-tree graph optimization, and native in-game `.build` exports.

## Quickstart

1. **Install `luajit` (needed for headless Path of Building 2):**
   ```bash
   sudo apt install luajit
   ```
   *(Python 3.15, `uv`, Node 26, `sqlite3`, `jq`, and `gh` are already installed on this machine.)*

2. **Sync live 1.0 upstream data into `vendor/` (gitignored):**
   ```bash
   ./scripts/sync-upstream.sh
   ```

3. **Read the project brief & open spec decisions:**
   - [docs/BRIEF.md](docs/BRIEF.md) — brainstorm summary, verified 1.0 data sources, architecture pillars, and open design questions.
   - [AGENTS.md](AGENTS.md) — rules and guardrails for AI agents working in this repository.

## Repository Layout

```text
poe2-build-lab/
├── AGENTS.md                 # Persistent instructions & guardrails for coding/build agents
├── README.md                 # Project overview & quickstart
├── docs/
│   └── BRIEF.md              # Initial brainstorm, verified 1.0 sources, and tooling spec draft
├── scripts/
│   └── sync-upstream.sh      # Shallow-clones/updates PoB2 (1.0 dev) & GGG 1.0 skilltree export
├── src/                      # Tooling source (indexers, PoB2 bridge, tree solver, exporters)
├── builds/                   # Drafted builds, PoB2 XML/codes, and in-game .build exports
├── tests/                    # Guardrail and calculation verification tests
└── vendor/                   # (gitignored) Upstream PoB2 & GGG skilltree repos
```
