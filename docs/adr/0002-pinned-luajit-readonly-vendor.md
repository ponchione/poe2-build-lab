---
id: ADR-0002
title: Pin headless LuaJIT and keep upstream vendor repositories read-only
status: accepted
date: 2026-12-12
reversibility: one_way_door
primitives: [workspace-config, pob-bridge, gamedata-index, cli-mcp]
applies_to:
  - "vendor.lock"
  - "scripts/**"
  - "src/config.rs"
  - "src/doctor.rs"
  - "src/pob/**"
  - "lua/**"
enforced_by:
  - "cargo run -- doctor --json"
  - "scripts/archcheck.py"
forbid_patterns:
  - pattern: "apt(-get)?\\s+install\\s+.*\\bluajit\\b"
    message: "Do not install distro luajit; compile pinned LuaJIT via ./scripts/setup-luajit.sh."
    paths: ["scripts/**", "src/**", "Makefile"]
  - pattern: "REGENERATE_MOD_CACHE\\s*=\\s*[\"']?1"
    message: "Never set REGENERATE_MOD_CACHE=1; PoB2 will rewrite vendor/PathOfBuilding-PoE2/src/Data/ModCache.lua."
    paths: ["scripts/**", "src/**", "lua/**"]
---

## Decision
Pin `PathOfBuilding-PoE2`, `poe2-skilltree-export`, `LuaJIT` (`2460b3ff`), and `luautf8` in `vendor.lock`, compile LuaJIT and `lua-utf8.so` into gitignored `.runtime/` via `scripts/setup-luajit.sh`, and keep `vendor/` completely clean and unmodified. Bump upstream commits only through `scripts/bump-upstream.sh` qualification.

## Why Not Alternatives
- **Distro `apt install luajit`:** Lacks PoB2 1.0 LuaJIT syntax extensions (`+=`, `..=`, `continue`, `?.`) and `lua-utf8.so`.
- **Tracking or patching `vendor/`:** Creates daily merge conflicts against PoB2 `dev` and breaks reproducible upstream diffs.

## Consequences for Agents
- Never edit files inside `vendor/` or hardcode PoE 2 1.0 numbers from memory; read `vendor/` or `data/poe2.db`.
- Always verify `vendor/` cleanliness and runtime health via `poe2lab doctor --json` and `make check`.
