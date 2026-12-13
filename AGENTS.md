# poe2-build-lab agent notes

Local build-crafting toolkit and live co-pilot for **Path of Exile 2 v1.0 (*Conquerors of Wraeclast*)** on WSL2 + Windows Steam.

## Read First

- `docs/architecture/primitives.yaml` — canonical L0–L4 building blocks, paths, entrypoints, and invariants.
- `docs/adr/` — active architecture decisions (`ADR-0001`..`ADR-0007`) and `forbid_patterns`.
- `.agents/skills/modern-web-guidance/SKILL.md` — Chrome `modern-web-guidance` skill (pinned CLI `1.0.0`, telemetry off; symlinked at `.claude/skills/modern-web-guidance/SKILL.md`); consult first for `web/` HTML/CSS/DOM work.
- `Makefile` — local verification gates, upstream bump harness, and runtime helpers.
- `vendor.lock` — pinned commits for `PathOfBuilding-PoE2`, `poe2-skilltree-export`, `LuaJIT`, and `luautf8`.

## Hard Rules

- **Ground truth only:** Never rely on pre-training memory for PoE 2 1.0 numbers, gem tags, passive nodes, or item mods. Read `vendor/` or `data/poe2.db`.
- **No hand-waved math:** Every build comparison, gem ranking, or tree tweak must run through headless `PathOfBuilding-PoE2` (`PobSupervisor`), verified against `APPLIED_STATE_MISMATCH`.
- **Anti-PoB-Warrior guardrails (`ADR-0004`):** Enforce honest buff/debuff uptime, starter-gear viability, survivability floors (Max Hit, recovery, genuine ailment answers), Spirit/Mana/Life/Attribute budgets, and playability limits. Never rank unparsed mechanics by partial numbers.
- **No inline code comments (`ADR-0005`):** Forbidden across `.rs`, `.lua`, `.js`, `.mjs`, `.sh`, `.py`. Rust `///`/`//!` doc comments (used by `clap`), Python docstrings, and tool directives stay. Run `scripts/strip-comments.py check HEAD` or `make strip-comments`.
- **Code over prose (`ADR-0001`):** Encode rules in `primitives.yaml`, frontmatter ADRs, linters, or tests rather than new Markdown essays. Delete finished plans/audits into git history.
- **Delete & fix root causes (`ADR-0007`):** Prefer deleting code and fixing root causes over workarounds, compatibility shims, or `#[allow(...)]`/`#[deprecated]`/`#[serde(alias = ...)]` suppressions. Migrate callers and delete old paths in the same change; ratchets in `docs/architecture/ratchets.yaml` only move down (`make tighten-ratchets`).
- **Test volume & integrity:** Add one behavioral test per change in an existing test file where one fits; never add tests that inspect source text or count calls; never weaken `scripts/promises.sh`, delete tests, or add `#[ignore]`.
- **Upstream & runtime hygiene (`ADR-0002`):** Keep `vendor/` clean and read-only; never use distro `luajit` or set `REGENERATE_MOD_CACHE=1`; bump `vendor.lock` only via `make bump-upstream`.
- **Live character isolation:** Personal builds under `builds/` are gitignored; keep verbose verification dumps under `.git/poe2-verify/` rather than the working tree.

## Verification

- Inner loop (fast, diff-classified, cached): `make check`
- Full pre-merge gate: `make check-full` and `make promises`
- Environment health: `make doctor`
- Upstream PoB2/skilltree qualification: `make bump-upstream`

## Reporting

- Keep answers after work short and concise. No prose.
