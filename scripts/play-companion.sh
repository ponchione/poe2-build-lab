#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

port="${POE2LAB_PORT:-3737}"
verify_dir="$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null || echo "$root/.git")/poe2-verify"
mkdir -p "$verify_dir/logs"
log_file="$verify_dir/companion-launch.log"
app_log_file="${POE2LAB_LOG_FILE:-$verify_dir/logs/app.jsonl}"

open_url() {
    local url="http://127.0.0.1:${port}"
    cmd.exe /C start "" "$url" < /dev/null >/dev/null 2>&1 \
        || powershell.exe -NoProfile -NonInteractive -InputFormat None -Command "Start-Process '$url'" < /dev/null >/dev/null 2>&1 \
        || true
}

if companion_json="$(curl -fsS --max-time 1 "http://127.0.0.1:${port}/api/companion" 2>/dev/null || true)"; then
    if [[ -n "$companion_json" ]]; then
        if grep -q '"companion_mode":true' <<<"$companion_json"; then
            echo "poe2lab companion already running on http://127.0.0.1:${port}; opening browser..."
            open_url
            exit 0
        fi
        curl -fsS --max-time 2 -X POST "http://127.0.0.1:${port}/api/session/shutdown" >/dev/null 2>&1 || true
        sleep 0.5
    fi
fi

if curl -fsS --max-time 1 "http://127.0.0.1:${port}/api/health" >/dev/null 2>&1; then
    pkill -f "poe2lab ui" 2>/dev/null || true
    sleep 0.5
fi

bin=""
if [[ -x "$root/target/debug/poe2lab" && -x "$root/target/release/poe2lab" ]]; then
    if [[ "$root/target/release/poe2lab" -nt "$root/target/debug/poe2lab" ]]; then
        bin="$root/target/release/poe2lab"
    else
        bin="$root/target/debug/poe2lab"
    fi
elif [[ -x "$root/target/debug/poe2lab" ]]; then
    bin="$root/target/debug/poe2lab"
elif [[ -x "$root/target/release/poe2lab" ]]; then
    bin="$root/target/release/poe2lab"
fi

if [[ -z "$bin" ]]; then
    echo "Building poe2lab binary..." | tee "$log_file"
    cargo build --quiet --bin poe2lab 2>&1 | tee -a "$log_file"
    bin="$root/target/debug/poe2lab"
fi

set +e
POE2LAB_LOG_FILE="$app_log_file" "$bin" ui --port "$port" --open --companion 2>&1 | tee "$log_file"
rc="${PIPESTATUS[0]}"
set -e

if ((rc != 0)); then
    echo ""
    echo "poe2lab exited with status $rc (launch log: $log_file, app log: $app_log_file)."
    if [[ -t 0 ]]; then
        read -r -p "Press Enter to close..."
    fi
    exit "$rc"
fi
