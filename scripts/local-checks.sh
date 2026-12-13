#!/usr/bin/env bash
set -euo pipefail

fast_mode=0
all_mode=0
pos=()
while (($#)); do
    case "$1" in
        --fast) fast_mode=1; shift ;;
        --all) all_mode=1; shift ;;
        -h|--help)
            echo "usage: scripts/local-checks.sh [--fast] [--all] [BASE] [HEAD]"
            exit 0
            ;;
        *) pos+=("$1"); shift ;;
    esac
done

base="${pos[0]:-HEAD}"
head="${pos[1]:-}"
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

changed_list() {
    {
        if [[ -n "$head" ]]; then
            git -c core.quotePath=false diff --no-renames --name-only "$base" "$head"
        else
            git -c core.quotePath=false diff --no-renames --name-only "$base"
            git -c core.quotePath=false ls-files --others --exclude-standard
        fi
    } | sort -u
}

changed="$(changed_list)"

need_rust=0
need_rust_integration=0
need_lua=0
need_web=0

if ((all_mode)); then
    need_rust=1
    need_lua=1
    need_web=1
    ((fast_mode == 0)) && need_rust_integration=1
else
    while IFS= read -r f; do
        [[ -z "$f" ]] && continue
        case "$f" in
            Cargo.toml|Cargo.lock|vendor.lock|Makefile|rustfmt.toml|scripts/local-checks.sh)
                need_rust=1; need_lua=1; need_web=1
                ((fast_mode == 0)) && need_rust_integration=1
                ;;
            src/*|tests/*)
                need_rust=1
                ((fast_mode == 0)) && need_rust_integration=1
                ;;
            lua/*)
                need_lua=1
                ((fast_mode == 0)) && need_rust_integration=1
                ;;
            web/*)
                need_web=1
                ;;
            profiles/*|overlays/*)
                ((fast_mode == 0)) && need_rust_integration=1
                ;;
        esac
    done <<< "$changed"
fi

head_sha="$(git rev-parse "${head:-HEAD}^{commit}")"
clean_at_head() { [[ -z "$(git status --porcelain)" && "$(git rev-parse HEAD)" == "$head_sha" ]]; }
toolchain="$({ rustc --version; node --version; cat vendor.lock; cat .runtime/manifest.json 2>/dev/null || true; } | sha256sum | cut -c1-16)"
records="$(git rev-parse --path-format=absolute --git-common-dir)/poe2-local-checks"
record="$records/$(git rev-parse "${head:-HEAD}^{tree}")-$toolchain"
reusable=false
if [[ "${POE2LAB_NO_CACHE:-}" != 1 ]] && clean_at_head; then
    reusable=true
    mkdir -p "$records"
    find "$records" -mindepth 1 -maxdepth 1 -mtime +14 -exec rm -rf {} +
fi

echo "==> comments" >&2
if [[ -n "$head" ]]; then
    scripts/strip-comments.py check "$base" --head "$head"
else
    scripts/strip-comments.py check "$base"
fi
if grep -Eq '^scripts/strip-comments(\.py|-fixtures/)' <<< "$changed" || ((all_mode)); then
    for input in scripts/strip-comments-fixtures/sample.*; do
        [[ "$input" == *.expected.* ]] && continue
        scripts/strip-comments.py strip "$input" | diff -u "${input%.*}.expected.${input##*.}" -
    done
fi

echo "==> archcheck" >&2
if [[ -n "$head" ]]; then
    scripts/archcheck.py --base "$base" --head "$head"
else
    scripts/archcheck.py --base "$base"
fi
if grep -Eq '^scripts/archcheck(_test)?\.py$' <<< "$changed" || ((all_mode)); then
    scripts/archcheck_test.py
fi

echo "==> vendor" >&2
for repo in vendor/PathOfBuilding-PoE2 vendor/poe2-skilltree-export; do
    if [[ -d "$repo/.git" ]] && [[ -n "$(git -C "$repo" status --short)" ]]; then
        echo "vendor repo is dirty: $repo" >&2
        git -C "$repo" status --short >&2
        exit 1
    fi
done

step_rust_lint() {
    local rs_files=()
    local f fmt_tmp
    while IFS= read -r f; do
        [[ "$f" == *.rs && -f "$f" ]] && rs_files+=("$f")
    done <<< "$changed"
    if ((${#rs_files[@]})); then
        for f in "${rs_files[@]}"; do
            fmt_tmp="$(mktemp)"
            if ! rustfmt --edition 2024 --emit stdout --config-path rustfmt.toml < "$f" > "$fmt_tmp"; then
                rm -f "$fmt_tmp"
                return 1
            fi
            if ! diff -u --label "$f" --label "$f (rustfmt)" "$f" "$fmt_tmp"; then
                rm -f "$fmt_tmp"
                return 1
            fi
            rm -f "$fmt_tmp"
        done
    fi
    cargo clippy --all-targets -- -D warnings
    cargo clippy --features radar-live --all-targets -- -D warnings
}

step_rust() {
    step_rust_lint
    cargo test --lib
}

step_lua() {
    local luajit=".runtime/bin/luajit"
    if [[ ! -x "$luajit" ]]; then
        echo "missing $luajit; run ./scripts/setup-luajit.sh" >&2
        return 1
    fi
    for f in lua/*.lua; do
        LUA_CHECK_FILE="$f" "$luajit" -e 'assert(loadfile(os.getenv("LUA_CHECK_FILE")))'
    done
}

step_web() {
    node --test web/ui.test.mjs
}

step_rust_full() {
    step_rust_lint
    cargo test
    cargo run --quiet -- doctor --json > /dev/null
    cargo run --quiet -- regress --json > /dev/null
}

logs="$(mktemp -d)"
trap 'for p in $(jobs -p); do pkill -TERM -P "$p"; kill "$p"; done 2>/dev/null; rm -rf "$logs"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

declare -A pid=() started=()
selected=() reused=()

run_step() {
    local name="$1"
    selected+=("$name")
    if $reusable && [[ -f "$record/$name" ]]; then
        echo "==> $name: cached pass ($(cat "$record/$name"))" >&2
        reused+=("$name")
        return 0
    fi
    echo "==> $name (log: $logs/$name.log)" >&2
    started[$name]=$SECONDS
    ( trap 'echo $SECONDS > "$logs/$name.end"' EXIT; "step_$name" ) > "$logs/$name.log" 2>&1 &
    pid[$name]=$!
}

if ((need_rust_integration)); then
    run_step rust_full
elif ((need_rust)); then
    run_step rust
fi
((need_lua)) && run_step lua
((need_web)) && run_step web

failed=() passed=()
for name in "${!pid[@]}"; do
    if wait "${pid[$name]}"; then
        passed+=("$name")
        end="$(cat "$logs/$name.end" 2>/dev/null || echo "$SECONDS")"
        echo "==> $name passed in $((end - started[$name]))s" >&2
    else
        failed+=("$name")
        end="$(cat "$logs/$name.end" 2>/dev/null || echo "$SECONDS")"
        echo "==> $name FAILED after $((end - started[$name]))s; log:" >&2
        cat "$logs/$name.log" >&2
    fi
done

if ((${#failed[@]})); then
    echo "local checks FAILED: ${failed[*]}" >&2
    exit 1
fi
if $reusable && clean_at_head; then
    mkdir -p "$record"
    for name in "${passed[@]}"; do
        echo "$head_sha at $(date -u +%FT%TZ)" > "$record/$name"
    done
fi
echo "local checks passed: ${selected[*]:-fast-guards-only}${reused[*]:+ (cached: ${reused[*]})}"
