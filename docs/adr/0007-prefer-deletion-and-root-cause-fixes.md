---
id: ADR-0007
title: Prefer deleting code and root-cause fixes over workarounds and legacy compatibility
status: accepted
date: 2026-12-13
reversibility: two_way_door
primitives: [factory-gates]
applies_to:
  - "src/**"
  - "lua/**"
  - "web/**"
  - "scripts/**"
  - "docs/architecture/ratchets.yaml"
enforced_by:
  - "scripts/archcheck.py"
  - "scripts/local-checks.sh"
  - "Cargo.toml"
forbid_patterns:
  - pattern: "#!?\\[allow\\("
    message: "Do not add #[allow(...)] suppressions in src/; delete dead code or refactor the root cause."
    paths: ["src/**"]
  - pattern: "#!?\\[deprecated\\b"
    message: "Do not deprecate internal code with #[deprecated]; migrate callers and delete the old path in the same change."
    paths: ["src/**"]
  - pattern: "serde\\([^)]*\\balias\\s*="
    message: "Do not add #[serde(alias = ...)] for backwards compatibility; migrate callers and delete old field names."
    paths: ["src/**"]
  - pattern: "(?:eslint-disable|@ts-(?:ignore|nocheck|expect-error)|luacheck:\\s*ignore)"
    message: "Do not suppress linter checks in web/ or lua/; fix or delete the offending code."
    paths: ["web/**", "lua/**"]
  - pattern: "(?i)\\b(?:backwards?_?compat|compat_?shim|legacy_?compat|legacy_?wrapper)\\b"
    message: "Do not introduce backwards-compatibility shims or legacy wrappers; migrate callers and delete the old path."
    paths: ["src/**", "lua/**", "web/**"]
---

## Decision
Prefer deleting code and fixing root causes over additive workarounds, defensive fallback branches, lint suppressions, or compatibility shims. Because `poe2-build-lab` is a solo local toolkit with no external API consumers, replacing an internal function, schema field, CLI flag, or `/api/*` route must migrate all callers and delete the old path in the same change.

Mechanically enforce steady code reduction via `scripts/archcheck.py` and `docs/architecture/ratchets.yaml`:
- Ratchets (`max_lines`, `file_lines`, `allow_attributes`, `legacy_layer_edges`) are strictly monotonic and zero-slack — ceilings can never increase, new oversized-file exemptions cannot be added, and any shrinkage must be locked in immediately via `make tighten-ratchets`.
- `/api/*` seam parity is bidirectional: orphan server routes in `src/ui/server.rs` not fetched by `web/` fail checks.
- Every `src/**/*.rs` file must be mounted from `src/lib.rs` or `src/main.rs`, and every production `web/**/*.js` module must be reachable from `web/app.js`.
- New `#[allow(...)]`, `#[deprecated]`, and `#[serde(alias = ...)]` attributes in `src/` are forbidden.

## Why Not Alternatives
- **Permissive ratchets and compatibility shims:** Agents default to additive patches, dual paths, and raising size ceilings when hitting caps, accumulating dead weight and obscuring invariants.
- **Global total-LOC caps:** Penalize legitimate new capabilities and incentivize unreadable code-golf or dropping PoE 2 edge cases (`ADR-0003` and `ADR-0004` always override brevity).

## Consequences for Agents
- Before adding a workaround or fallback branch, fix the broken invariant at the source and delete superseded code in the same change.
- Never raise ceilings or add new files to `docs/architecture/ratchets.yaml`; split or simplify oversized files instead, and run `make tighten-ratchets` whenever shrinking a ratcheted file or removing a `#[allow(...)]`.
- Delete unused modules, helpers, and `/api/*` endpoints immediately instead of deprecating or hiding them behind lint suppressions.
