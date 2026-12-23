# poe2-build-lab

Local, ground-truth-verified build-crafting toolkit and live gameplay co-pilot for **Path of Exile 2 (v1.0 — Conquerors of Wraeclast)**.

Pairs headless `PathOfBuilding-PoE2` (`LuaJIT`) calculations with a Rust 1.0 passive-tree legality solver, 6-pass Anti-PoB-Warrior guardrails, SQLite+FTS5 mechanics/synergy index, GGG `.build` exporter, stdio MCP server, and loopback interactive skill-tree workbench (`web/`).

## Quickstart

1. **Sync pinned upstream repos into `vendor/` (gitignored):**
   ```bash
   ./scripts/sync-upstream.sh
   ```
2. **Compile pinned headless LuaJIT + `lua-utf8.so` into `.runtime/` (gitignored, no `sudo`):**
   ```bash
   ./scripts/setup-luajit.sh
   ```
3. **Build the SQLite+FTS5 mechanics index and verify the toolchain:**
   ```bash
   make ingest
   make doctor
   ```
4. **Run local verification gates:**
   ```bash
   make check
   make promises
   ```
5. **Launch live co-pilot tools (auto-updates repo, latest qualified PoB2/skilltree, runtime, binary, and DB on launch):**
   ```bash
   make play
   make install-desktop-shortcut
   ```
6. **One-command full upgrade (pull repo, qualify & apply latest PoB2/skilltree, build, and ingest):**
   ```bash
   make upgrade
   ```

## Architecture & Commands

- Architecture map: `docs/architecture/primitives.yaml` and `docs/adr/`
- All dev/verification commands: `make help` (defined in `Makefile`)
- Upstream bumps: `make bump-upstream` qualifies latest `PathOfBuilding-PoE2` (`dev`) and `poe2-skilltree-export` in an isolated worktree before touching `vendor.lock`; `make upgrade` runs the full pull + upstream bump + build + ingest pipeline (`scripts/upgrade.sh`)
