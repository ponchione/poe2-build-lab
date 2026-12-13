---
id: ADR-0005
title: Ban inline code comments via AST enforcement
status: accepted
date: 2026-12-12
reversibility: two_way_door
primitives: [factory-gates, cli-mcp]
applies_to:
  - "src/**"
  - "lua/**"
  - "web/**"
  - "scripts/**"
enforced_by:
  - "scripts/strip-comments.py"
  - "scripts/local-checks.sh"
---

## Decision
Ban inline and explanatory code comments across `.rs`, `.lua`, `.js`, `.mjs`, `.sh`, and `.py` files, enforced on diffs by `scripts/strip-comments.py` (tree-sitter AST). Preserve only runtime values (Rust `///` and `//!` doc comments used by `clap` `--help` and rustdoc, Python docstrings) and required tool directives (`#!`, `// SAFETY:`, `# shellcheck`, PEP 723 `# ///`, JS/Lua tool pragmas).

## Why Not Alternatives
- **Allowing free-form inline comments:** AI-generated prose comments rot quickly, duplicate obvious code, and mask poor function/variable naming.
- **Stripping Rust `///` doc comments:** Breaks `clap` runtime CLI `--help` descriptions in `src/cli/`.

## Consequences for Agents
- Express intent through clear function/type names and small cohesive functions instead of comments.
- Run `scripts/strip-comments.py fix HEAD` (or `make strip-comments`) if a check flags newly added comments.
