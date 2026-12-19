#!/usr/bin/env bash
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/play-companion.sh [options]

Auto-updates this checkout, pinned vendor repos, LuaJIT runtime, poe2lab binary,
and data/poe2.db when stale, then launches (or restarts) poe2lab companion UI.

Options:
  --bump-upstream   Also qualify & apply latest PoB2 + skilltree before launch
  --no-update       Skip running scripts/upgrade.sh before launch
  --no-pull         Skip git pull while still syncing vendor, binary, and DB
  --release         Build and launch target/release/poe2lab instead of debug
  --restart         Force restarting an already-running companion server
  --no-open         Do not open the browser automatically
  --port <port>     Loopback HTTP port (default: POE2LAB_PORT or 3737)
  -h, --help        Show this help message
EOF
}

read_lock() {
    local lock_file="$1"
    local section="$2"
    local key="$3"
    awk -v sec="[${section}]" -v k="${key}" '
        $0 == sec { in_sec = 1; next }
        /^\[/ { in_sec = 0 }
        in_sec && $0 ~ "^" k "[[:space:]]*=" {
            sub("^" k "[[:space:]]*=[[:space:]]*\"", "")
            sub("\".*$", "")
            print
            exit
        }
    ' "$lock_file"
}

file_sha256() {
    local p="$1"
    if [[ -f "$p" ]]; then
        sha256sum "$p" | awk '{print $1}'
    fi
}

pause_on_failure() {
    local rc="$1"
    local log_file="$2"
    local app_log_file="$3"
    echo ""
    echo "poe2lab exited with status $rc (launch log: $log_file, app log: $app_log_file)."
    if [[ -t 0 ]]; then
        read -r -p "Press Enter to close..."
    fi
}

open_url() {
    local port="$1"
    local url="http://127.0.0.1:${port}"
    cmd.exe /C start "" "$url" < /dev/null >/dev/null 2>&1 \
        || powershell.exe -NoProfile -NonInteractive -InputFormat None -Command "Start-Process '$url'" < /dev/null >/dev/null 2>&1 \
        || true
}

health_matches_pins() {
    local health_json="$1"
    local pob2_rev="$2"
    local tree_rev="$3"
    [[ -n "$health_json" && -n "$pob2_rev" && -n "$tree_rev" ]] || return 1
    grep -Eq "\"pob2_rev\"[[:space:]]*:[[:space:]]*\"${pob2_rev}\"" <<<"$health_json" \
        && grep -Eq "\"skilltree_rev\"[[:space:]]*:[[:space:]]*\"${tree_rev}\"" <<<"$health_json"
}

stop_existing_server() {
    local port="$1"
    curl -fsS --max-time 2 -X POST "http://127.0.0.1:${port}/api/session/shutdown" >/dev/null 2>&1 || true
    local i
    for ((i = 0; i < 25; i++)); do
        if ! curl -fsS --max-time 1 "http://127.0.0.1:${port}/api/health" >/dev/null 2>&1; then
            return 0
        fi
        sleep 0.2
    done
    pkill -f "poe2lab ui" 2>/dev/null || true
    sleep 0.5
}

upgrade_status_file=""
cleanup_status_file() {
    if [[ -n "$upgrade_status_file" ]]; then
        rm -f "$upgrade_status_file"
    fi
}
trap cleanup_status_file EXIT

main() {
    export PATH="$HOME/.cargo/bin:$PATH"
    local root
    root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
    cd "$root"

    local orig_args=("$@")
    local port="${POE2LAB_PORT:-3737}"
    local no_update=0
    local no_pull=0
    local bump_upstream=0
    local profile="debug"
    local force_restart=0
    local open_browser=1

    if [[ "${POE2LAB_AUTO_UPDATE:-1}" == "0" ]]; then
        no_update=1
    fi
    if [[ "${POE2LAB_NO_BROWSER:-0}" == "1" ]]; then
        open_browser=0
    fi

    while (($#)); do
        case "$1" in
            --bump-upstream)
                bump_upstream=1
                shift
                ;;
            --no-update)
                no_update=1
                shift
                ;;
            --no-pull)
                no_pull=1
                shift
                ;;
            --release)
                profile="release"
                shift
                ;;
            --restart)
                force_restart=1
                shift
                ;;
            --no-open)
                open_browser=0
                shift
                ;;
            --port)
                if (($# < 2)); then
                    echo "missing value for --port" >&2
                    exit 1
                fi
                port="$2"
                shift 2
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            *)
                echo "unknown argument: $1" >&2
                usage >&2
                exit 1
                ;;
        esac
    done

    local verify_dir
    verify_dir="$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null || echo "$root/.git")/poe2-verify"
    mkdir -p "$verify_dir/logs"
    local log_file="$verify_dir/companion-launch.log"
    local app_log_file="${POE2LAB_LOG_FILE:-$verify_dir/logs/app.jsonl}"
    local running_sig_file="$verify_dir/companion-running-${port}.sig"

    local any_updated="${POE2LAB_PLAY_ALREADY_UPDATED:-0}"
    local bin="$root/target/${profile}/poe2lab"
    local pob2_rev=""
    local skilltree_rev=""

    if ((no_update == 0)); then
        local launcher_before launcher_after upgrade_rc=0
        launcher_before="$(file_sha256 "$root/scripts/play-companion.sh")"
        upgrade_status_file="$(mktemp "$verify_dir/upgrade-status.XXXXXX")"

        local upgrade_args=(--status-file "$upgrade_status_file")
        ((no_pull)) && upgrade_args+=(--no-pull)
        ((bump_upstream)) && upgrade_args+=(--bump-upstream)
        [[ "$profile" == "release" ]] && upgrade_args+=(--release)

        set +e
        "$root/scripts/upgrade.sh" "${upgrade_args[@]}" 2>&1 | tee "$log_file"
        upgrade_rc="${PIPESTATUS[0]}"
        set -e

        if ((upgrade_rc != 0)); then
            pause_on_failure "$upgrade_rc" "$log_file" "$app_log_file"
            exit "$upgrade_rc"
        fi

        local k v
        while IFS='=' read -r k v; do
            case "$k" in
                ANY_UPDATED) any_updated="$v" ;;
                BIN_PATH) [[ -n "$v" ]] && bin="$v" ;;
                POB2_REV) pob2_rev="$v" ;;
                SKILLTREE_REV) skilltree_rev="$v" ;;
            esac
        done < "$upgrade_status_file"
        rm -f "$upgrade_status_file"
        upgrade_status_file=""

        launcher_after="$(file_sha256 "$root/scripts/play-companion.sh")"
        if [[ "$launcher_before" != "$launcher_after" ]]; then
            exec env POE2LAB_PLAY_ALREADY_UPDATED="$any_updated" "$root/scripts/play-companion.sh" --no-update ${orig_args[@]+"${orig_args[@]}"}
        fi
    else
        if [[ -z "${POE2LAB_PLAY_ALREADY_UPDATED:-}" ]]; then
            : > "$log_file"
        fi
        if [[ ! -x "$bin" ]]; then
            echo "Building poe2lab binary..." | tee -a "$log_file"
            local build_rc=0
            set +e
            if [[ "$profile" == "release" ]]; then
                cargo build --release --bin poe2lab 2>&1 | tee -a "$log_file"
            else
                cargo build --bin poe2lab 2>&1 | tee -a "$log_file"
            fi
            build_rc="${PIPESTATUS[0]}"
            set -e
            if ((build_rc != 0)); then
                pause_on_failure "$build_rc" "$log_file" "$app_log_file"
                exit "$build_rc"
            fi
            any_updated=1
        fi
        pob2_rev="$(read_lock "$root/vendor.lock" pob2 rev)"
        skilltree_rev="$(read_lock "$root/vendor.lock" skilltree rev)"
    fi

    local bin_sig head_sha current_sig
    bin_sig="$(stat -c '%i:%s:%Y' "$bin" 2>/dev/null || echo none)"
    head_sha="$(git rev-parse HEAD 2>/dev/null || echo none)"
    current_sig="${bin_sig}|${head_sha}"

    local companion_json health_json
    companion_json="$(curl -fsS --max-time 1 "http://127.0.0.1:${port}/api/companion" 2>/dev/null || true)"
    health_json="$(curl -fsS --max-time 1 "http://127.0.0.1:${port}/api/health" 2>/dev/null || true)"

    if [[ -n "$companion_json" ]] && grep -q '"companion_mode":true' <<<"$companion_json"; then
        local sig_matches=1
        if [[ -f "$running_sig_file" ]] && [[ "$(cat "$running_sig_file" 2>/dev/null || true)" != "$current_sig" ]]; then
            sig_matches=0
        fi
        if ((any_updated == 0 && force_restart == 0 && sig_matches == 1)) && health_matches_pins "$health_json" "$pob2_rev" "$skilltree_rev"; then
            echo "poe2lab companion already up to date on http://127.0.0.1:${port}; opening browser..." | tee -a "$log_file"
            if ((open_browser)); then
                open_url "$port"
            fi
            exit 0
        fi
        echo "Restarting poe2lab companion on http://127.0.0.1:${port} to apply updates..." | tee -a "$log_file"
        stop_existing_server "$port"
    elif [[ -n "$companion_json" || -n "$health_json" ]]; then
        echo "Stopping existing non-companion poe2lab server on http://127.0.0.1:${port}..." | tee -a "$log_file"
        stop_existing_server "$port"
    fi

    printf '%s\n' "$current_sig" > "$running_sig_file"

    local ui_args=(ui --port "$port" --companion)
    ((open_browser)) && ui_args+=(--open)

    local rc=0
    set +e
    POE2LAB_LOG_FILE="$app_log_file" "$bin" "${ui_args[@]}" 2>&1 | tee -a "$log_file"
    rc="${PIPESTATUS[0]}"
    set -e

    rm -f "$running_sig_file"
    if ((rc != 0)); then
        pause_on_failure "$rc" "$log_file" "$app_log_file"
        exit "$rc"
    fi
}

main "$@"
