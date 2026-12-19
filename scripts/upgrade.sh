#!/usr/bin/env bash
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/upgrade.sh [options]

Idempotently updates this repository, pinned vendor repos, compiled LuaJIT
runtime, poe2lab binary, and data/poe2.db (running only steps that are missing
or stale).

Options:
  --bump-upstream     Qualify & apply latest PoB2 + skilltree via bump-upstream.sh --apply
  --no-pull           Skip git fetch / fast-forward pull of this repository
  --release           Build target/release/poe2lab instead of target/debug/poe2lab
  --force-ingest      Force rebuilding data/poe2.db even when fresh
  --check-only        Check staleness without modifying files (exit 0=fresh, 2=stale)
  --status-file <p>   Write KEY=VALUE summary of actions taken
  -h, --help          Show this help message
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

run_with_timeout() {
    local secs="$1"
    shift
    if command -v timeout >/dev/null 2>&1; then
        timeout "$secs" "$@"
    else
        "$@"
    fi
}

file_sig() {
    local p="$1"
    if [[ -e "$p" ]]; then
        stat -c '%i:%s:%Y' "$p" 2>/dev/null || true
    fi
}

file_sha256() {
    local p="$1"
    if [[ -f "$p" ]]; then
        sha256sum "$p" | awk '{print $1}'
    fi
}

check_binary_and_stamp() {
    local root="$1"
    local bin="$2"
    local stamp="$3"
    local mode="$4"
    python3 - "$root" "$bin" "$stamp" "$mode" <<'PY'
import hashlib
import json
import os
import sys
from pathlib import Path

root = Path(sys.argv[1])
bin_path = Path(sys.argv[2])
stamp_path = Path(sys.argv[3])
mode = sys.argv[4]


def collect_rust_inputs() -> list[Path]:
    paths: list[Path] = []
    for name in ("Cargo.toml", "Cargo.lock", "build.rs"):
        p = root / name
        if p.is_file():
            paths.append(p)
    cargo_cfg = root / ".cargo"
    if cargo_cfg.is_dir():
        paths.extend(sorted(p for p in cargo_cfg.rglob("*") if p.is_file()))
    src_dir = root / "src"
    if src_dir.is_dir():
        paths.extend(sorted(p for p in src_dir.rglob("*") if p.is_file()))
    return paths


def compute_hash(paths: list[Path]) -> str:
    h = hashlib.sha256()
    for p in paths:
        rel = p.relative_to(root).as_posix()
        h.update(rel.encode("utf-8"))
        h.update(b"\0")
        h.update(p.read_bytes())
        h.update(b"\0")
    return h.hexdigest()


def bin_sig() -> str:
    st = bin_path.stat()
    return f"{st.st_ino}:{st.st_size}:{st.st_mtime_ns}"


inputs = collect_rust_inputs()
src_hash = compute_hash(inputs)

if mode == "write":
    if bin_path.is_file():
        stamp_path.parent.mkdir(parents=True, exist_ok=True)
        stamp_path.write_text(
            json.dumps({"src_hash": src_hash, "bin_sig": bin_sig()}) + "\n",
            encoding="utf-8",
        )
    sys.exit(0)

if not (bin_path.is_file() and os.access(bin_path, os.X_OK)):
    print("missing binary")
    sys.exit(2)

bin_mtime = bin_path.stat().st_mtime_ns
for p in inputs:
    if p.stat().st_mtime_ns > bin_mtime:
        print(f"source newer than binary ({p.relative_to(root).as_posix()})")
        sys.exit(2)

sig = bin_sig()
if stamp_path.is_file():
    try:
        prev = json.loads(stamp_path.read_text(encoding="utf-8"))
    except Exception:
        prev = {}
    if prev.get("bin_sig") == sig and prev.get("src_hash") != src_hash:
        print("source hash changed")
        sys.exit(2)

if mode == "check-refresh":
    stamp_path.parent.mkdir(parents=True, exist_ok=True)
    stamp_path.write_text(
        json.dumps({"src_hash": src_hash, "bin_sig": sig}) + "\n",
        encoding="utf-8",
    )
sys.exit(0)
PY
}

check_db_and_stamp() {
    local root="$1"
    local stamp="$2"
    local mode="$3"
    python3 - "$root" "$stamp" "$mode" <<'PY'
import hashlib
import json
import re
import sqlite3
import sys
import tomllib
from pathlib import Path

root = Path(sys.argv[1])
stamp_path = Path(sys.argv[2])
mode = sys.argv[3]
db_path = root / "data" / "poe2.db"


def collect_ingest_code() -> list[Path]:
    paths: list[Path] = []
    lua_dir = root / "lua"
    if lua_dir.is_dir():
        paths.extend(sorted(lua_dir.glob("dump_gamedata*.lua")))
    ingest_dir = root / "src" / "ingest"
    if ingest_dir.is_dir():
        paths.extend(sorted(p for p in ingest_dir.rglob("*.rs") if p.is_file()))
    schema_rs = root / "src" / "db" / "schema.rs"
    if schema_rs.is_file():
        paths.append(schema_rs)
    return paths


def compute_code_hash(paths: list[Path]) -> str:
    h = hashlib.sha256()
    for p in paths:
        rel = p.relative_to(root).as_posix()
        h.update(rel.encode("utf-8"))
        h.update(b"\0")
        h.update(p.read_bytes())
        h.update(b"\0")
    return h.hexdigest()


def expected_schema_version() -> str | None:
    schema_rs = root / "src" / "db" / "schema.rs"
    if not schema_rs.is_file():
        return None
    m = re.search(r'pub\s+const\s+SCHEMA_VERSION\s*:\s*&str\s*=\s*"([^"]+)"', schema_rs.read_text(encoding="utf-8"))
    return m.group(1) if m else None


def read_db_meta() -> dict[str, str] | None:
    if not db_path.is_file():
        return None
    try:
        conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
        rows = conn.execute("SELECT key, value FROM meta").fetchall()
        conn.close()
        return {str(k): str(v) for k, v in rows}
    except Exception:
        return None


def file_sha(path: Path) -> str | None:
    if not path.is_file():
        return None
    return hashlib.sha256(path.read_bytes()).hexdigest()


code_paths = collect_ingest_code()
code_hash = compute_code_hash(code_paths)

if mode == "write":
    meta = read_db_meta()
    if meta is not None:
        stamp_path.parent.mkdir(parents=True, exist_ok=True)
        stamp_path.write_text(
            json.dumps({"code_hash": code_hash, "ingested_at": meta.get("ingested_at", "")}) + "\n",
            encoding="utf-8",
        )
    sys.exit(0)

if not db_path.is_file():
    print("missing data/poe2.db")
    sys.exit(2)

meta = read_db_meta()
if meta is None:
    print("unreadable data/poe2.db")
    sys.exit(2)

lock_path = root / "vendor.lock"
if not lock_path.is_file():
    print("missing vendor.lock")
    sys.exit(2)

lock = tomllib.loads(lock_path.read_text(encoding="utf-8"))
exp_schema = expected_schema_version()
if exp_schema and meta.get("schema_version") != exp_schema:
    print(f"schema_version mismatch ({meta.get('schema_version')} != {exp_schema})")
    sys.exit(2)

for meta_key, lock_section in (
    ("pob2_rev", "pob2"),
    ("skilltree_rev", "skilltree"),
    ("luajit_rev", "luajit"),
    ("luautf8_rev", "luautf8"),
):
    expected_rev = (lock.get(lock_section) or {}).get("rev")
    if expected_rev and meta.get(meta_key) != expected_rev:
        print(f"{meta_key} mismatch")
        sys.exit(2)

overlay_sha = file_sha(root / "overlays" / "patch_1_0.toml")
if overlay_sha and meta.get("overlay_sha256") != overlay_sha:
    print("overlay changed")
    sys.exit(2)

data_json_sha = file_sha(root / "vendor" / "poe2-skilltree-export" / "data.json")
if data_json_sha and meta.get("data_json_sha256") != data_json_sha:
    print("skilltree data.json changed")
    sys.exit(2)

db_mtime = db_path.stat().st_mtime_ns
for p in code_paths:
    if p.stat().st_mtime_ns > db_mtime:
        print(f"ingest code newer than poe2.db ({p.relative_to(root).as_posix()})")
        sys.exit(2)

ingested_at = meta.get("ingested_at", "")
if stamp_path.is_file():
    try:
        prev = json.loads(stamp_path.read_text(encoding="utf-8"))
    except Exception:
        prev = {}
    if prev.get("ingested_at") == ingested_at and prev.get("code_hash") != code_hash:
        print("ingest code hash changed")
        sys.exit(2)

if mode == "check-refresh":
    stamp_path.parent.mkdir(parents=True, exist_ok=True)
    stamp_path.write_text(
        json.dumps({"code_hash": code_hash, "ingested_at": ingested_at}) + "\n",
        encoding="utf-8",
    )
sys.exit(0)
PY
}

ls_remote_head() {
    local repo="$1"
    local branch="$2"
    local timeout_secs="${POE2LAB_NET_TIMEOUT_SECS:-8}"
    local out
    out="$(run_with_timeout "$timeout_secs" env GIT_TERMINAL_PROMPT=0 git ls-remote "$repo" "refs/heads/${branch}" 2>/dev/null || true)"
    awk 'NR == 1 && $1 ~ /^[0-9a-fA-F]{7,}$/ { print $1; exit }' <<<"$out"
}

can_auto_reconcile_vendor_lock() {
    local root="$1"
    local remote_sha="$2"
    python3 - "$root" "$remote_sha" <<'PY'
import hashlib, json, subprocess, sys, tomllib
from pathlib import Path

root = Path(sys.argv[1])
remote_sha = sys.argv[2]
local_bytes = (root / "vendor.lock").read_bytes()

remote_proc = subprocess.run(
    ["git", "-C", str(root), "show", f"{remote_sha}:vendor.lock"],
    capture_output=True,
)
if remote_proc.returncode == 0 and remote_proc.stdout == local_bytes:
    sys.exit(0)

common = subprocess.run(
    ["git", "-C", str(root), "rev-parse", "--path-format=absolute", "--git-common-dir"],
    capture_output=True,
    text=True,
)
verify_dir = Path(common.stdout.strip() if common.returncode == 0 and common.stdout.strip() else str(root / ".git")) / "poe2-verify"
marker = verify_dir / "upstream-applied-lock.json"
local_sha = hashlib.sha256(local_bytes).hexdigest()
if marker.is_file():
    try:
        meta = json.loads(marker.read_text(encoding="utf-8"))
        if meta.get("vendor_lock_sha256") == local_sha:
            sys.exit(0)
    except Exception:
        pass

head_proc = subprocess.run(
    ["git", "-C", str(root), "show", "HEAD:vendor.lock"],
    capture_output=True,
)
if head_proc.returncode != 0:
    sys.exit(1)
try:
    head_lock = tomllib.loads(head_proc.stdout.decode("utf-8"))
    local_lock = tomllib.loads(local_bytes.decode("utf-8"))
except Exception:
    sys.exit(1)

if set(head_lock.keys()) != set(local_lock.keys()):
    sys.exit(1)
for sec in head_lock:
    if sec not in ("pob2", "skilltree") and head_lock[sec] != local_lock[sec]:
        sys.exit(1)

vendor_map = {"pob2": root / "vendor" / "PathOfBuilding-PoE2", "skilltree": root / "vendor" / "poe2-skilltree-export"}
for sec, repo_dir in vendor_map.items():
    h = dict(head_lock.get(sec) or {})
    l = dict(local_lock.get(sec) or {})
    h_rev = h.pop("rev", "")
    l_rev = l.pop("rev", "")
    h.pop("tag", None)
    l.pop("tag", None)
    if h != l:
        sys.exit(1)
    if h_rev != l_rev:
        if not (repo_dir / ".git").exists():
            sys.exit(1)
        has_head_rev = subprocess.run(
            ["git", "-C", str(repo_dir), "cat-file", "-e", f"{h_rev}^{{commit}}"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        ).returncode == 0
        if has_head_rev:
            rc = subprocess.run(
                ["git", "-C", str(repo_dir), "merge-base", "--is-ancestor", h_rev, l_rev],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            ).returncode
            if rc != 0:
                sys.exit(1)
        else:
            shallow = subprocess.run(
                ["git", "-C", str(repo_dir), "rev-parse", "--is-shallow-repository"],
                capture_output=True,
                text=True,
            ).stdout.strip()
            cur_head = subprocess.run(
                ["git", "-C", str(repo_dir), "rev-parse", "HEAD"],
                capture_output=True,
                text=True,
            ).stdout.strip()
            if shallow != "true" or cur_head != l_rev:
                sys.exit(1)
sys.exit(0)
PY
}

reconcile_vendor_lock_after_pull() {
    local root="$1"
    local saved_lock="$2"
    local remote_touched_lock="$3"
    python3 - "$root" "$saved_lock" "$remote_touched_lock" <<'PY'
import datetime, hashlib, json, re, subprocess, sys, tomllib
from pathlib import Path

root = Path(sys.argv[1])
saved_path = Path(sys.argv[2])
remote_touched = sys.argv[3] == "1"
lock_path = root / "vendor.lock"

common = subprocess.run(
    ["git", "-C", str(root), "rev-parse", "--path-format=absolute", "--git-common-dir"],
    capture_output=True,
    text=True,
)
verify_dir = Path(common.stdout.strip() if common.returncode == 0 and common.stdout.strip() else str(root / ".git")) / "poe2-verify"
marker = verify_dir / "upstream-applied-lock.json"

saved_bytes = saved_path.read_bytes()
pulled_bytes = lock_path.read_bytes()

if not remote_touched:
    lock_path.write_bytes(saved_bytes)
    sys.exit(0)

if pulled_bytes == saved_bytes:
    marker.unlink(missing_ok=True)
    sys.exit(0)

pulled_text = pulled_bytes.decode("utf-8")
pulled_lock = tomllib.loads(pulled_text)
saved_lock = tomllib.loads(saved_bytes.decode("utf-8"))

def replace_section_rev(text: str, section: str, new_rev: str) -> str:
    lines = text.splitlines(keepends=True)
    in_sec = False
    out = []
    for line in lines:
        stripped = line.strip()
        if stripped == f"[{section}]":
            in_sec = True
        elif stripped.startswith("["):
            in_sec = False
        elif in_sec and re.match(r'^rev\s*=\s*"[^"]*"', stripped):
            line = re.sub(r'^(\s*rev\s*=\s*")[^"]*(")', rf'\g<1>{new_rev}\g<2>', line)
        out.append(line)
    return "".join(out)

vendor_map = {"pob2": root / "vendor" / "PathOfBuilding-PoE2", "skilltree": root / "vendor" / "poe2-skilltree-export"}
merged_text = pulled_text
kept_local = False
for sec, repo_dir in vendor_map.items():
    p_sec = pulled_lock.get(sec) or {}
    s_sec = saved_lock.get(sec) or {}
    p_rev = p_sec.get("rev", "")
    s_rev = s_sec.get("rev", "")
    if (
        p_rev
        and s_rev
        and p_rev != s_rev
        and p_sec.get("repo") == s_sec.get("repo")
        and p_sec.get("branch") == s_sec.get("branch")
        and (repo_dir / ".git").exists()
    ):
        rc = subprocess.run(
            ["git", "-C", str(repo_dir), "merge-base", "--is-ancestor", p_rev, s_rev],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        ).returncode
        if rc == 0:
            merged_text = replace_section_rev(merged_text, sec, s_rev)
            kept_local = True

if kept_local and merged_text != pulled_text:
    merged_bytes = merged_text.encode("utf-8")
    lock_path.write_bytes(merged_bytes)
    merged_lock = tomllib.loads(merged_text)
    marker.parent.mkdir(parents=True, exist_ok=True)
    marker.write_text(json.dumps({
        "vendor_lock_sha256": hashlib.sha256(merged_bytes).hexdigest(),
        "pob2_rev": (merged_lock.get("pob2") or {}).get("rev", ""),
        "skilltree_rev": (merged_lock.get("skilltree") or {}).get("rev", ""),
        "applied_at": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    }) + "\n", encoding="utf-8")
else:
    marker.unlink(missing_ok=True)
PY
}

write_status() {
    local status_file="$1"
    [[ -n "$status_file" ]] || return 0
    mkdir -p "$(dirname "$status_file")"
    cat > "$status_file" <<EOF
ANY_UPDATED=${ANY_UPDATED}
REPO_UPDATED=${REPO_UPDATED}
VENDOR_UPDATED=${VENDOR_UPDATED}
RUNTIME_UPDATED=${RUNTIME_UPDATED}
BINARY_UPDATED=${BINARY_UPDATED}
DB_UPDATED=${DB_UPDATED}
UPSTREAM_BUMPED=${UPSTREAM_BUMPED}
BIN_PATH=${BIN_PATH}
POB2_REV=${POB2_REV}
SKILLTREE_REV=${SKILLTREE_REV}
EOF
}

main() {
    export PATH="$HOME/.cargo/bin:$PATH"
    local root
    root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
    cd "$root"

    local orig_args=("$@")
    local bump_upstream=0
    local no_pull=0
    local profile="debug"
    local force_ingest=0
    local check_only=0
    local status_file=""

    while (($#)); do
        case "$1" in
            --bump-upstream)
                bump_upstream=1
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
            --force-ingest)
                force_ingest=1
                shift
                ;;
            --check-only)
                check_only=1
                shift
                ;;
            --status-file)
                if (($# < 2)); then
                    echo "missing value for --status-file" >&2
                    exit 1
                fi
                status_file="$2"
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

    if [[ "${POE2LAB_NO_PULL:-0}" == "1" ]]; then
        no_pull=1
    fi

    ANY_UPDATED=0
    REPO_UPDATED="${POE2LAB_UPGRADE_REPO_UPDATED:-0}"
    VENDOR_UPDATED=0
    RUNTIME_UPDATED=0
    BINARY_UPDATED=0
    DB_UPDATED=0
    UPSTREAM_BUMPED=0
    local stale_items=()
    local updated_items=()
    if ((REPO_UPDATED)); then
        ANY_UPDATED=1
        updated_items+=("repo")
    fi

    local net_timeout="${POE2LAB_NET_TIMEOUT_SECS:-8}"

    if ((no_pull == 0)) && git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
        local branch upstream staged_dirty unstaged_dirty vendor_lock_only=0
        branch="$(git symbolic-ref --quiet --short HEAD 2>/dev/null || true)"
        upstream="$(git rev-parse --abbrev-ref --symbolic-full-name '@{u}' 2>/dev/null || true)"
        staged_dirty="$(git diff --cached --name-only)"
        unstaged_dirty="$(git diff --name-only)"
        if [[ -z "$staged_dirty" && "$unstaged_dirty" == "vendor.lock" ]]; then
            vendor_lock_only=1
        fi
        if [[ -z "$branch" || -z "$upstream" ]]; then
            echo "==> repo: skipping git pull (no upstream tracking branch)"
        elif ((vendor_lock_only == 0)) && { [[ -n "$staged_dirty" ]] || [[ -n "$unstaged_dirty" ]]; }; then
            echo "==> repo: skipping git pull (local tracked modifications present)"
        else
            local fetch_rc=0
            run_with_timeout "$net_timeout" env GIT_TERMINAL_PROMPT=0 git fetch --quiet || fetch_rc=$?
            if ((fetch_rc != 0)); then
                echo "==> repo: remote unreachable; continuing with local checkout"
            else
                local local_sha remote_sha
                local_sha="$(git rev-parse HEAD)"
                remote_sha="$(git rev-parse '@{u}')"
                if [[ "$local_sha" == "$remote_sha" ]]; then
                    echo "==> repo: up to date (${local_sha:0:7})"
                elif git merge-base --is-ancestor "$local_sha" "$remote_sha"; then
                    local remote_touched_lock=0 lock_conflict=0
                    if ((vendor_lock_only)) && ! git diff --quiet "$local_sha" "$remote_sha" -- vendor.lock; then
                        remote_touched_lock=1
                        if ! can_auto_reconcile_vendor_lock "$root" "$remote_sha"; then
                            lock_conflict=1
                        fi
                    fi
                    if ((lock_conflict)); then
                        echo "==> repo: skipping git pull (local vendor.lock conflicts with remote vendor.lock update)"
                    elif ((check_only)); then
                        echo "==> repo: update available (${local_sha:0:7} -> ${remote_sha:0:7})"
                        stale_items+=("repo")
                    else
                        local self_before self_after saved_lock=""
                        self_before="$(file_sha256 "$root/scripts/upgrade.sh")"
                        if ((vendor_lock_only)); then
                            saved_lock="$(mktemp)"
                            cp "$root/vendor.lock" "$saved_lock"
                            git checkout -- vendor.lock
                        fi
                        echo "==> repo: fast-forwarding ${branch} (${local_sha:0:7} -> ${remote_sha:0:7})..."
                        if git merge --ff-only --quiet "$remote_sha"; then
                            if [[ -n "$saved_lock" ]]; then
                                reconcile_vendor_lock_after_pull "$root" "$saved_lock" "$remote_touched_lock"
                                rm -f "$saved_lock"
                            fi
                            REPO_UPDATED=1
                            ANY_UPDATED=1
                            updated_items+=("repo")
                            self_after="$(file_sha256 "$root/scripts/upgrade.sh")"
                            if [[ "$self_before" != "$self_after" ]]; then
                                exec env POE2LAB_UPGRADE_REPO_UPDATED=1 "$root/scripts/upgrade.sh" --no-pull ${orig_args[@]+"${orig_args[@]}"}
                            fi
                        else
                            if [[ -n "$saved_lock" ]]; then
                                cp "$saved_lock" "$root/vendor.lock"
                                rm -f "$saved_lock"
                            fi
                            echo "==> repo: fast-forward merge failed; continuing with local checkout" >&2
                        fi
                    fi
                else
                    echo "==> repo: ${branch} differs from ${upstream}; skipping fast-forward pull"
                fi
            fi
        fi
    fi

    local lock_file="$root/vendor.lock"
    if [[ ! -f "$lock_file" ]]; then
        echo "missing $lock_file" >&2
        exit 1
    fi

    POB2_REV="$(read_lock "$lock_file" pob2 rev)"
    SKILLTREE_REV="$(read_lock "$lock_file" skilltree rev)"
    local luajit_rev luautf8_rev
    luajit_rev="$(read_lock "$lock_file" luajit rev)"
    luautf8_rev="$(read_lock "$lock_file" luautf8 rev)"

    local pob2_cur="" tree_cur="" vendor_stale=0
    if [[ -d "$root/vendor/PathOfBuilding-PoE2/.git" ]]; then
        pob2_cur="$(git -C "$root/vendor/PathOfBuilding-PoE2" rev-parse HEAD 2>/dev/null || true)"
    fi
    if [[ -d "$root/vendor/poe2-skilltree-export/.git" ]]; then
        tree_cur="$(git -C "$root/vendor/poe2-skilltree-export" rev-parse HEAD 2>/dev/null || true)"
    fi
    if [[ "$pob2_cur" != "$POB2_REV" || "$tree_cur" != "$SKILLTREE_REV" ]]; then
        vendor_stale=1
    fi

    if ((vendor_stale)); then
        if ((check_only)); then
            echo "==> vendor: stale (expected pob2=${POB2_REV:0:7} tree=${SKILLTREE_REV:0:7})"
            stale_items+=("vendor")
        else
            echo "==> vendor: syncing pinned repositories..."
            "$root/scripts/sync-upstream.sh"
            VENDOR_UPDATED=1
            ANY_UPDATED=1
            updated_items+=("vendor")
        fi
    fi

    local runtime_stale=0
    local manifest="$root/.runtime/manifest.json"
    if [[ ! -x "$root/.runtime/bin/luajit" || ! -f "$root/.runtime/lib/lua-utf8.so" || ! -f "$manifest" ]]; then
        runtime_stale=1
    elif ! grep -q "\"luajit_rev\": \"${luajit_rev}\"" "$manifest" || ! grep -q "\"luautf8_rev\": \"${luautf8_rev}\"" "$manifest"; then
        runtime_stale=1
    fi

    if ((runtime_stale)); then
        if ((check_only)); then
            echo "==> runtime: stale or missing (.runtime/)"
            stale_items+=("runtime")
        else
            echo "==> runtime: building pinned LuaJIT + lua-utf8..."
            "$root/scripts/setup-luajit.sh"
            RUNTIME_UPDATED=1
            ANY_UPDATED=1
            updated_items+=("runtime")
        fi
    fi

    BIN_PATH="$root/target/${profile}/poe2lab"
    local build_stamp="$root/target/${profile}/.upgrade-build.stamp"
    local bin_reason="" bin_rc=0
    if ((check_only)); then
        bin_reason="$(check_binary_and_stamp "$root" "$BIN_PATH" "$build_stamp" check 2>&1)" || bin_rc=$?
        if ((bin_rc != 0)); then
            echo "==> binary: stale (${bin_reason})"
            stale_items+=("binary")
        fi
    else
        bin_reason="$(check_binary_and_stamp "$root" "$BIN_PATH" "$build_stamp" check-refresh 2>&1)" || bin_rc=$?
        if ((bin_rc != 0)); then
            local before_sig after_sig
            before_sig="$(file_sig "$BIN_PATH")"
            echo "==> binary: building ${profile} poe2lab (${bin_reason})..."
            if [[ "$profile" == "release" ]]; then
                cargo build --release --bin poe2lab
            else
                cargo build --bin poe2lab
            fi
            after_sig="$(file_sig "$BIN_PATH")"
            check_binary_and_stamp "$root" "$BIN_PATH" "$build_stamp" write
            if [[ "$before_sig" != "$after_sig" ]]; then
                BINARY_UPDATED=1
                ANY_UPDATED=1
                updated_items+=("binary")
            fi
        fi
    fi

    if ((bump_upstream)); then
        local pob2_repo pob2_branch tree_repo tree_branch
        pob2_repo="$(read_lock "$lock_file" pob2 repo)"
        pob2_branch="$(read_lock "$lock_file" pob2 branch)"
        tree_repo="$(read_lock "$lock_file" skilltree repo)"
        tree_branch="$(read_lock "$lock_file" skilltree branch)"
        local remote_pob2 remote_tree
        remote_pob2="$(ls_remote_head "$pob2_repo" "${pob2_branch:-dev}")"
        remote_tree="$(ls_remote_head "$tree_repo" "${tree_branch:-main}")"
        if [[ -z "$remote_pob2" || -z "$remote_tree" ]]; then
            echo "unable to reach upstream GitHub repos for --bump-upstream" >&2
            exit 1
        fi
        if [[ "$remote_pob2" != "$POB2_REV" || "$remote_tree" != "$SKILLTREE_REV" ]]; then
            if ((check_only)); then
                echo "==> upstream: newer commit available (pob2=${remote_pob2:0:7}, tree=${remote_tree:0:7})"
                stale_items+=("upstream")
            else
                echo "==> upstream: qualifying & applying update (pob2 ${POB2_REV:0:7}->${remote_pob2:0:7}, tree ${SKILLTREE_REV:0:7}->${remote_tree:0:7})..."
                "$root/scripts/bump-upstream.sh" --apply
                POB2_REV="$(read_lock "$lock_file" pob2 rev)"
                SKILLTREE_REV="$(read_lock "$lock_file" skilltree rev)"
                UPSTREAM_BUMPED=1
                VENDOR_UPDATED=1
                DB_UPDATED=1
                ANY_UPDATED=1
                updated_items+=("upstream")
                check_db_and_stamp "$root" "$root/data/.upgrade-ingest.stamp" write
            fi
        else
            echo "==> upstream: PoB2 (${POB2_REV:0:7}) and skilltree (${SKILLTREE_REV:0:7}) already at latest"
        fi
    fi

    local db_stamp="$root/data/.upgrade-ingest.stamp"
    local db_reason="" db_rc=0
    if ((force_ingest)); then
        db_reason="forced"
        db_rc=2
    elif ((check_only)); then
        db_reason="$(check_db_and_stamp "$root" "$db_stamp" check 2>&1)" || db_rc=$?
    else
        db_reason="$(check_db_and_stamp "$root" "$db_stamp" check-refresh 2>&1)" || db_rc=$?
    fi

    if ((db_rc != 0)); then
        if ((check_only)); then
            echo "==> db: stale (${db_reason})"
            stale_items+=("db")
        else
            echo "==> db: rebuilding data/poe2.db (${db_reason})..."
            "$BIN_PATH" --root "$root" ingest --json >/dev/null
            check_db_and_stamp "$root" "$db_stamp" write
            DB_UPDATED=1
            ANY_UPDATED=1
            updated_items+=("db")
        fi
    fi

    write_status "$status_file"

    if ((check_only)); then
        if ((${#stale_items[@]})); then
            echo "==> stale: ${stale_items[*]}"
            exit 2
        fi
        echo "==> poe2lab is up to date"
        exit 0
    fi

    if ((${#updated_items[@]})); then
        echo "==> poe2lab ready (updated: ${updated_items[*]})"
    else
        echo "==> poe2lab ready (already up to date)"
    fi
}

main "$@"
