---
id: ADR-0006
title: Keep workbench UI zero-bundler, loopback-only, and offline-exportable
status: accepted
date: 2026-12-12
reversibility: two_way_door
primitives: [workbench-ui]
applies_to:
  - "src/ui/**"
  - "web/**"
enforced_by:
  - "web/ui.test.mjs"
  - "tests/ui_e2e_tests.rs"
  - "scripts/archcheck.py"
forbid_patterns:
  - pattern: "https?://(cdn\\.|unpkg\\.com|cdn\\.jsdelivr\\.net|cdnjs\\.cloudflare\\.com)"
    message: "External CDN URLs are forbidden in web/; keep the workbench strictly offline-capable."
    paths: ["web/**"]
  - pattern: "0\\.0\\.0\\.0"
    message: "poe2lab ui must bind strictly to 127.0.0.1 loopback."
    paths: ["src/ui/**"]
---

## Decision
Serve `web/` as zero-bundler vanilla ES6 modules from a loopback-only (`127.0.0.1`) Axum server inside `poe2lab ui`, test pure frontend logic with built-in `node --test web/ui.test.mjs` (zero `node_modules`), verify every fetched `/api/*` route in `web/api.js` and `web/companion_api.js` is registered in `src/ui/server.rs`, and keep `--export-html` generating a single self-contained offline HTML file.

## Why Not Alternatives
- **Vite/React/npm frontend toolchain:** Adds node dependency churn, build latency, and complicates single-file offline HTML bundling for a local solo workbench.

## Consequences for Agents
- Never add `package.json` dependencies, external CDN links, or non-loopback binds to `web/` or `src/ui/`.
- Consult `.agents/skills/modern-web-guidance/SKILL.md` (symlinked at `.claude/skills/modern-web-guidance/SKILL.md`) before implementing or changing HTML/CSS/DOM patterns in `web/`, keeping zero-bundler offline rules authoritative over any bundler/polyfill advice.
- Whenever adding or renaming an endpoint in `web/api.js`, `web/companion_api.js`, or `src/ui/server.rs`, keep both sides in lockstep so `scripts/archcheck.py` and `tests/ui_e2e_tests.rs` stay green.
