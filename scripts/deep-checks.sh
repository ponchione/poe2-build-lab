#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

check_vendor_clean() {
    local phase="$1"
    for repo in vendor/PathOfBuilding-PoE2 vendor/poe2-skilltree-export; do
        if [[ -d "$repo/.git" ]] && [[ -n "$(git -C "$repo" status --short)" ]]; then
            echo "deep-checks: vendor repo dirty ($phase): $repo" >&2
            git -C "$repo" status --short >&2
            exit 1
        fi
    done
}

start_sec=$SECONDS

echo "==> vendor cleanliness (pre-check)" >&2
check_vendor_clean "before"

echo "==> worker perf & RSS budgets" >&2
unset REGENERATE_MOD_CACHE CI LUA_INIT LUA_INIT_5_1
node scripts/worker-bench.mjs

echo "==> vendor cleanliness (post-worker)" >&2
check_vendor_clean "after-worker"

echo "==> headless browser UI smoke (live + offline)" >&2
node scripts/ui-smoke.mjs

echo "==> vendor cleanliness (post-ui-smoke)" >&2
check_vendor_clean "after-ui-smoke"

elapsed=$((SECONDS - start_sec))
echo "deep-checks: PASS (${elapsed}s)"
