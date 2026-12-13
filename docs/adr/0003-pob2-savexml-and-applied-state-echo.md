---
id: ADR-0003
title: Drive PoB2 via save-XML with applied-state echo and cache isolation
status: accepted
date: 2026-12-12
reversibility: one_way_door
primitives: [buildspec-codec, pob-bridge, eval-regress, optimizer, exporter]
applies_to:
  - "src/buildspec/**"
  - "src/pob/**"
  - "lua/pob2_worker.lua"
  - "src/eval.rs"
  - "src/regress.rs"
  - "src/optimizer/**"
  - "src/export/**"
enforced_by:
  - "tests/pob_bridge_tests.rs"
  - "tests/milestone1_tests.rs"
  - "scripts/promises.sh"
---

## Decision
Serialize `BuildSpec` to PoB2 save-file XML (`loadBuildFromXML`) as the single canonical engine input, keep one persistent LuaJIT worker in `PobSupervisor`, verify every `load`/`mutate` against an explicit applied-state echo (`APPLIED_STATE_MISMATCH`), clear `GlobalCache.cachedData.CALCULATOR` per override, and unconditionally restore `node.allocMode` and `activeItemSet.weaponSet`.

## Why Not Alternatives
- **Mutating PoB2 internal Lua tables directly from scratch:** Fragile against daily `PathOfBuilding-PoE2` `dev` refactors; save-file XML is PoB2's own backwards-compatible contract and feeds share codes directly.
- **Trusting PoB2 output without echo checks:** PoB2 silently drops disconnected passives, illegal weapon-set paths, and unresolved gems without raising errors.

## Consequences for Agents
- Never silence `APPLIED_STATE_MISMATCH` or skip Tier C full-load verification for final optimizer/export results.
- Keep `skill_id` distinct from `gem_id` in `BuildSpec` and replay committed mutations after any worker poison/restart.
