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
                      (keeps the current pins when GitHub is unreachable or the update fails)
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

upgrade_py() {
    python3 - "$@" <<'PY'
import datetime, hashlib, json, os, re, sqlite3, subprocess, sys, tomllib
from pathlib import Path

cmd, root = sys.argv[1], Path(sys.argv[2])
VENDOR_MAP = {"pob2": root / "vendor" / "PathOfBuilding-PoE2", "skilltree": root / "vendor" / "poe2-skilltree-export"}


def compute_hash(paths: list[Path]) -> str:
    h = hashlib.sha256()
    for p in paths:
        h.update(p.relative_to(root).as_posix().encode("utf-8"))
        h.update(b"\0")
        h.update(p.read_bytes())
        h.update(b"\0")
    return h.hexdigest()


def write_json(path: Path, payload: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(payload) + "\n", encoding="utf-8")


def read_json(path: Path) -> dict:
    try:
        return json.loads(path.read_text(encoding="utf-8")) if path.is_file() else {}
    except Exception:
        return {}


def verify_marker() -> Path:
    common = subprocess.run(["git", "-C", str(root), "rev-parse", "--path-format=absolute", "--git-common-dir"], capture_output=True, text=True)
    base = common.stdout.strip() if common.returncode == 0 and common.stdout.strip() else str(root / ".git")
    return Path(base) / "poe2-verify" / "upstream-applied-lock.json"


def git_rc(repo: Path, *args: str) -> int:
    return subprocess.run(["git", "-C", str(repo), *args], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode


def git_out(repo: Path, *args: str) -> str:
    return subprocess.run(["git", "-C", str(repo), *args], capture_output=True, text=True).stdout.strip()


if cmd == "bin":
    bin_path, stamp_path, mode = Path(sys.argv[3]), Path(sys.argv[4]), sys.argv[5]
    inputs = [root / n for n in ("Cargo.toml", "Cargo.lock", "build.rs") if (root / n).is_file()]
    for d in (root / ".cargo", root / "src"):
        if d.is_dir():
            inputs.extend(sorted(p for p in d.rglob("*") if p.is_file()))
    src_hash = compute_hash(inputs)
    bin_sig = lambda: (lambda st: f"{st.st_ino}:{st.st_size}:{st.st_mtime_ns}")(bin_path.stat())
    if mode == "write":
        if bin_path.is_file():
            write_json(stamp_path, {"src_hash": src_hash, "bin_sig": bin_sig()})
        sys.exit(0)
    if not (bin_path.is_file() and os.access(bin_path, os.X_OK)):
        print("missing binary"); sys.exit(2)
    bin_mtime = bin_path.stat().st_mtime_ns
    for p in inputs:
        if p.stat().st_mtime_ns > bin_mtime:
            print(f"source newer than binary ({p.relative_to(root).as_posix()})"); sys.exit(2)
    sig = bin_sig()
    prev = read_json(stamp_path)
    if prev.get("bin_sig") == sig and prev.get("src_hash") != src_hash:
        print("source hash changed"); sys.exit(2)
    if mode == "check-refresh":
        write_json(stamp_path, {"src_hash": src_hash, "bin_sig": sig})
    sys.exit(0)

elif cmd == "db":
    stamp_path, mode, db_path = Path(sys.argv[3]), sys.argv[4], root / "data" / "poe2.db"
    code_paths: list[Path] = []
    if (root / "lua").is_dir():
        code_paths.extend(sorted((root / "lua").glob("dump_gamedata*.lua")))
        if (root / "lua" / "pob2_common.lua").is_file():
            code_paths.append(root / "lua" / "pob2_common.lua")
    if (root / "src" / "ingest").is_dir():
        code_paths.extend(sorted(p for p in (root / "src" / "ingest").rglob("*.rs") if p.is_file()))
    schema_rs = root / "src" / "db" / "schema.rs"
    if schema_rs.is_file():
        code_paths.append(schema_rs)
    code_hash = compute_hash(code_paths)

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

    meta = read_db_meta()
    if mode == "write":
        if meta is not None:
            write_json(stamp_path, {"code_hash": code_hash, "ingested_at": meta.get("ingested_at", "")})
        sys.exit(0)
    if not db_path.is_file():
        print("missing data/poe2.db"); sys.exit(2)
    if meta is None:
        print("unreadable data/poe2.db"); sys.exit(2)
    lock_path = root / "vendor.lock"
    if not lock_path.is_file():
        print("missing vendor.lock"); sys.exit(2)
    lock = tomllib.loads(lock_path.read_text(encoding="utf-8"))
    if schema_rs.is_file():
        m = re.search(r'pub\s+const\s+SCHEMA_VERSION\s*:\s*&str\s*=\s*"([^"]+)"', schema_rs.read_text(encoding="utf-8"))
        if m and meta.get("schema_version") != m.group(1):
            print(f"schema_version mismatch ({meta.get('schema_version')} != {m.group(1)})"); sys.exit(2)
    for mk, sec in (("pob2_rev", "pob2"), ("skilltree_rev", "skilltree"), ("luajit_rev", "luajit"), ("luautf8_rev", "luautf8")):
        exp = (lock.get(sec) or {}).get("rev")
        if exp and meta.get(mk) != exp:
            print(f"{mk} mismatch"); sys.exit(2)
    for rel, mk, msg in (
        (root / "overlays" / "patch_1_0.toml", "overlay_sha256", "overlay changed"),
        (root / "vendor" / "poe2-skilltree-export" / "data.json", "data_json_sha256", "skilltree data.json changed"),
    ):
        if rel.is_file() and meta.get(mk) != hashlib.sha256(rel.read_bytes()).hexdigest():
            print(msg); sys.exit(2)
    db_mtime = db_path.stat().st_mtime_ns
    for p in code_paths:
        if p.stat().st_mtime_ns > db_mtime:
            print(f"ingest code newer than poe2.db ({p.relative_to(root).as_posix()})"); sys.exit(2)
    ingested_at = meta.get("ingested_at", "")
    prev = read_json(stamp_path)
    if prev.get("ingested_at") == ingested_at and prev.get("code_hash") != code_hash:
        print("ingest code hash changed"); sys.exit(2)
    if mode == "check-refresh":
        write_json(stamp_path, {"code_hash": code_hash, "ingested_at": ingested_at})
    sys.exit(0)

elif cmd == "can-reconcile":
    remote_sha = sys.argv[3]
    local_bytes = (root / "vendor.lock").read_bytes()
    remote_proc = subprocess.run(["git", "-C", str(root), "show", f"{remote_sha}:vendor.lock"], capture_output=True)
    if remote_proc.returncode == 0 and remote_proc.stdout == local_bytes:
        sys.exit(0)
    if read_json(verify_marker()).get("vendor_lock_sha256") == hashlib.sha256(local_bytes).hexdigest():
        sys.exit(0)
    head_proc = subprocess.run(["git", "-C", str(root), "show", "HEAD:vendor.lock"], capture_output=True)
    if head_proc.returncode != 0:
        sys.exit(1)
    try:
        head_lock = tomllib.loads(head_proc.stdout.decode("utf-8"))
        local_lock = tomllib.loads(local_bytes.decode("utf-8"))
    except Exception:
        sys.exit(1)
    if set(head_lock) != set(local_lock) or any(head_lock[s] != local_lock[s] for s in head_lock if s not in VENDOR_MAP):
        sys.exit(1)
    for sec, repo_dir in VENDOR_MAP.items():
        h, l = dict(head_lock.get(sec) or {}), dict(local_lock.get(sec) or {})
        h_rev, l_rev = h.pop("rev", ""), l.pop("rev", "")
        h.pop("tag", None); l.pop("tag", None)
        if h != l:
            sys.exit(1)
        if h_rev != l_rev:
            if not (repo_dir / ".git").exists():
                sys.exit(1)
            if git_rc(repo_dir, "cat-file", "-e", f"{h_rev}^{{commit}}") == 0:
                if git_rc(repo_dir, "merge-base", "--is-ancestor", h_rev, l_rev) != 0:
                    sys.exit(1)
            elif git_out(repo_dir, "rev-parse", "--is-shallow-repository") != "true" or git_out(repo_dir, "rev-parse", "HEAD") != l_rev:
                sys.exit(1)
    sys.exit(0)

elif cmd == "reconcile":
    saved_path, remote_touched, lock_path, marker = Path(sys.argv[3]), sys.argv[4] == "1", root / "vendor.lock", verify_marker()
    saved_bytes, pulled_bytes = saved_path.read_bytes(), lock_path.read_bytes()
    if not remote_touched:
        lock_path.write_bytes(saved_bytes); sys.exit(0)
    if pulled_bytes == saved_bytes:
        marker.unlink(missing_ok=True); sys.exit(0)
    pulled_text = pulled_bytes.decode("utf-8")
    pulled_lock, saved_lock = tomllib.loads(pulled_text), tomllib.loads(saved_bytes.decode("utf-8"))

    def replace_section_rev(text: str, section: str, new_rev: str) -> str:
        in_sec, out = False, []
        for line in text.splitlines(keepends=True):
            s = line.strip()
            if s == f"[{section}]": in_sec = True
            elif s.startswith("["): in_sec = False
            elif in_sec and re.match(r'^rev\s*=\s*"[^"]*"', s):
                line = re.sub(r'^(\s*rev\s*=\s*")[^"]*(")', rf'\g<1>{new_rev}\g<2>', line)
            out.append(line)
        return "".join(out)

    merged_text, kept_local = pulled_text, False
    for sec, repo_dir in VENDOR_MAP.items():
        p_sec, s_sec = pulled_lock.get(sec) or {}, saved_lock.get(sec) or {}
        p_rev, s_rev = p_sec.get("rev", ""), s_sec.get("rev", "")
        if (
            p_rev and s_rev and p_rev != s_rev
            and p_sec.get("repo") == s_sec.get("repo") and p_sec.get("branch") == s_sec.get("branch")
            and (repo_dir / ".git").exists() and git_rc(repo_dir, "merge-base", "--is-ancestor", p_rev, s_rev) == 0
        ):
            merged_text = replace_section_rev(merged_text, sec, s_rev)
            kept_local = True
    if kept_local and merged_text != pulled_text:
        merged_bytes = merged_text.encode("utf-8")
        lock_path.write_bytes(merged_bytes)
        merged_lock = tomllib.loads(merged_text)
        write_json(marker, {
            "vendor_lock_sha256": hashlib.sha256(merged_bytes).hexdigest(),
            "pob2_rev": (merged_lock.get("pob2") or {}).get("rev", ""),
            "skilltree_rev": (merged_lock.get("skilltree") or {}).get("rev", ""),
            "applied_at": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        })
    else:
        marker.unlink(missing_ok=True)
PY
}

ls_remote_head() {
    local out
    out="$(run_with_timeout "${POE2LAB_NET_TIMEOUT_SECS:-8}" env GIT_TERMINAL_PROMPT=0 git ls-remote "$1" "refs/heads/$2" 2>/dev/null || true)"
    awk 'NR == 1 && $1 ~ /^[0-9a-fA-F]{7,}$/ { print $1; exit }' <<<"$out"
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
            --bump-upstream) bump_upstream=1; shift ;;
            --no-pull) no_pull=1; shift ;;
            --release) profile="release"; shift ;;
            --force-ingest) force_ingest=1; shift ;;
            --check-only) check_only=1; shift ;;
            --status-file) (($# < 2)) && { echo "missing value for --status-file" >&2; exit 1; }; status_file="$2"; shift 2 ;;
            -h|--help) usage; exit 0 ;;
            *) echo "unknown argument: $1" >&2; usage >&2; exit 1 ;;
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
                        if ! upgrade_py can-reconcile "$root" "$remote_sha"; then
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
                                upgrade_py reconcile "$root" "$saved_lock" "$remote_touched_lock"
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
        bin_reason="$(upgrade_py bin "$root" "$BIN_PATH" "$build_stamp" check 2>&1)" || bin_rc=$?
        if ((bin_rc != 0)); then
            echo "==> binary: stale (${bin_reason})"
            stale_items+=("binary")
        fi
    else
        bin_reason="$(upgrade_py bin "$root" "$BIN_PATH" "$build_stamp" check-refresh 2>&1)" || bin_rc=$?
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
            upgrade_py bin "$root" "$BIN_PATH" "$build_stamp" write
            if [[ "$before_sig" != "$after_sig" ]]; then
                BINARY_UPDATED=1
                ANY_UPDATED=1
                updated_items+=("binary")
            fi
        fi
    fi

    local upstream_kept=""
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
            if ((check_only)); then
                echo "unable to reach upstream GitHub repos for --bump-upstream" >&2
                exit 1
            fi
            upstream_kept="GitHub unreachable"
        elif [[ "$remote_pob2" != "$POB2_REV" || "$remote_tree" != "$SKILLTREE_REV" ]]; then
            if ((check_only)); then
                echo "==> upstream: newer commit available (pob2=${remote_pob2:0:7}, tree=${remote_tree:0:7})"
                stale_items+=("upstream")
            else
                echo "==> upstream: qualifying & applying update (pob2 ${POB2_REV:0:7}->${remote_pob2:0:7}, tree ${SKILLTREE_REV:0:7}->${remote_tree:0:7})..."
                if "$root/scripts/bump-upstream.sh" --apply --bin "$BIN_PATH"; then
                    POB2_REV="$(read_lock "$lock_file" pob2 rev)"
                    SKILLTREE_REV="$(read_lock "$lock_file" skilltree rev)"
                    UPSTREAM_BUMPED=1
                    VENDOR_UPDATED=1
                    DB_UPDATED=1
                    ANY_UPDATED=1
                    updated_items+=("upstream")
                    upgrade_py db "$root" "$root/data/.upgrade-ingest.stamp" write
                else
                    upstream_kept="update to ${remote_pob2:0:7} failed"
                fi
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
        db_reason="$(upgrade_py db "$root" "$db_stamp" check 2>&1)" || db_rc=$?
    else
        db_reason="$(upgrade_py db "$root" "$db_stamp" check-refresh 2>&1)" || db_rc=$?
    fi

    if ((db_rc != 0)); then
        if ((check_only)); then
            echo "==> db: stale (${db_reason})"
            stale_items+=("db")
        else
            echo "==> db: rebuilding data/poe2.db (${db_reason})..."
            "$BIN_PATH" --root "$root" ingest --json >/dev/null
            upgrade_py db "$root" "$db_stamp" write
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

    if [[ -n "$upstream_kept" ]]; then
        echo "==> upstream: ${upstream_kept}; staying on PoB2 ${POB2_REV:0:7}"
    fi
    if ((${#updated_items[@]})); then
        echo "==> poe2lab ready (updated: ${updated_items[*]})"
    elif [[ -n "$upstream_kept" ]]; then
        echo "==> poe2lab ready"
    else
        echo "==> poe2lab ready (already up to date)"
    fi
}

main "$@"
