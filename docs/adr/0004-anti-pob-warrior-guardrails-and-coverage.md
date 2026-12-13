---
id: ADR-0004
title: Enforce Anti-PoB-Warrior guardrails and honest model-coverage reporting
status: accepted
date: 2026-12-12
reversibility: one_way_door
primitives: [gamedata-index, passive-tree, guardrails, synergy-radar, optimizer, character-copilot]
applies_to:
  - "src/tree/**"
  - "src/guardrails/**"
  - "src/synergy/**"
  - "src/optimizer/**"
  - "src/ingest/**"
  - "src/character/**"
  - "src/copilot/**"
  - "profiles/**"
  - "overlays/**"
enforced_by:
  - "tests/tree_legality_tests.rs"
  - "tests/guardrails_tests.rs"
  - "scripts/promises.sh"
---

## Decision
Validate 8-rule PoE 2 v1.0 passive tree legality before PoB2 ever computes a build, enforce all 6 Anti-PoB-Warrior audit passes (coverage honesty, funded buff/debuff uptime, starter-gear viability, survivability floors and genuine ailment answers, Spirit/Mana/Life/Attribute budgets, clunk limits), aggregate full `grantedEffectList` coverage, and never rank unparsed mechanics by partial numbers.

## Why Not Alternatives
- **Pure DPS maximization over raw PoB2 output:** Produces PoB-warrior builds with unbacked charges/shocks, illegal trees, collapsed Act/Map defenses, or inflated partial-parse ascendancies that fail mid-campaign.

## Consequences for Agents
- Every guardrail check must have negative test coverage proving a violating build fails; never weaken floors or bypass Pass 1–6 to make an optimizer run look better.
- Resolve passive names and coverage through class/ascendancy `overridePairs`, and verify real gameplay edge cases (CI, Eternal Youth, WS splits, life costs, staged skills) in `scripts/promises.sh`.
