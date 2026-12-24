SHELL := /usr/bin/env bash
.DEFAULT_GOAL := help

BASE ?= HEAD

.PHONY: help check check-full check-all check-deep ui-smoke promises archcheck tighten-ratchets strip-comments doctor regress ingest extract-assets loot-tiers bump-upstream upgrade fmt ui play install-desktop-shortcut watch

help: ## Show available targets
	@awk 'BEGIN {FS = ":.*## "} /^[a-zA-Z0-9_-]+:.*## / {printf "  %-16s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

check: ## Fast diff-classified local checks (comments, archcheck, vendor, clippy, lua, web, unit tests)
	@scripts/local-checks.sh --fast $(BASE)

check-full: ## Full diff-classified local checks including integration tests and regress
	@scripts/local-checks.sh $(BASE)

check-all: ## Force all local checks regardless of git diff
	@scripts/local-checks.sh --all $(BASE)

check-deep: ## Run PoB2 worker perf/RSS budgets and headless browser UI smoke
	@scripts/deep-checks.sh

ui-smoke: ## Run headless browser smoke checks for live poe2lab ui and --export-html
	@node scripts/ui-smoke.mjs

promises: ## Run executable build-truth promises (fail if any promise skips or regresses)
	@scripts/promises.sh

archcheck: ## Validate primitives.yaml, ADRs, layers, ratchets, seams, and test integrity
	@scripts/archcheck.py --base $(BASE)

tighten-ratchets: ## Lock in shrunken ceilings and removed allows in docs/architecture/ratchets.yaml
	@scripts/archcheck.py --tighten

strip-comments: ## Remove inline code comments added since BASE (default HEAD)
	@scripts/strip-comments.py fix $(BASE)

doctor: ## Verify pinned vendor repos, LuaJIT runtime, PoB2 worker boot, and WSL2 BuildPlanner
	@cargo run --quiet -- doctor

regress: ## Run PoB2 regression parity suite against pinned baselines
	@cargo run --quiet -- regress --json

ingest: ## Rebuild data/poe2.db from pinned vendor/ and overlays/patch_1_0.toml
	@cargo run --quiet -- ingest --json

extract-assets: ## Extract PoE 2 v1.0 item/gem/rune icons from local Steam install into data/game-assets/
	@cargo run --quiet -- extract-assets

loot-tiers: ## Refresh loot filter value tiers in profiles/loot_tiers.toml from poe.ninja prices
	@scripts/refresh-loot-tiers.py

bump-upstream: ## Qualify latest PoB2 dev and skilltree in an isolated worktree before bumping vendor.lock
	@scripts/bump-upstream.sh

upgrade: ## Pull repo, qualify & apply PoB2 upstream, sync vendor/runtime, build binary, and refresh poe2.db
	@scripts/upgrade.sh --bump-upstream

fmt: ## Format Rust source files with rustfmt
	@cargo fmt

ui: ## Launch local loopback workbench UI in browser
	@cargo run -- ui --open

play: ## Auto-update repo/PoB2/runtime/binary/DB and launch companion workbench UI
	@scripts/play-companion.sh

install-desktop-shortcut: ## Create PoE2 Build Lab.lnk on Windows Desktop via WSL2 PowerShell
	@scripts/install-desktop-shortcut.sh

watch: ## Start live Windows clipboard loot watcher for the active character
	@cargo run -- watch
