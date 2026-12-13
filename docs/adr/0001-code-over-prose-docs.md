---
id: ADR-0001
title: Represent architecture and rules as code, catalogs, and tests instead of prose docs
status: accepted
date: 2026-12-12
reversibility: one_way_door
primitives: [factory-gates]
applies_to:
  - "AGENTS.md"
  - "README.md"
  - "docs/**"
  - "scripts/**"
enforced_by:
  - "scripts/archcheck.py"
  - "scripts/local-checks.sh"
---

## Decision
Keep operational truth in executable code, `docs/architecture/primitives.yaml`, terse frontmatter ADRs under `docs/adr/`, and named tests in `scripts/promises.sh`. Delete completed plans, launch brainstorms, and one-off audits into git history once their invariants live in code or tests, and fail local checks if backticked repo paths in `AGENTS.md` or `README.md` go stale.

## Why Not Alternatives
- **Long living design/spec/audit Markdown files:** Silently drift from a fast-moving ~99k LOC codebase, bloat every agent context window, and give false confidence when prose says one thing and code does another.

## Consequences for Agents
- Before creating a `.md` file, ask whether the rule belongs in `primitives.yaml`, a frontmatter ADR with `forbid_patterns`, a linter, or a test.
- Keep `AGENTS.md` to irreducible repo rules and delete finished task lists or audit reports once their regression tests land.
