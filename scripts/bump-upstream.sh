#!/usr/bin/env bash
set -euo pipefail

apply_mode=0
bin=""
while (($#)); do
    case "$1" in
        --apply) apply_mode=1; shift ;;
        --bin) (($# < 2)) && { echo "missing value for --bin" >&2; exit 1; }; bin="$2"; shift 2 ;;
        -h|--help)
            echo "usage: scripts/bump-upstream.sh [--apply] [--bin <poe2lab>]"
            exit 0
            ;;
        *) echo "unknown arg: $1" >&2; exit 1 ;;
    esac
done

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

verify_dir="$(git rev-parse --path-format=absolute --git-common-dir)/poe2-verify"
mkdir -p "$verify_dir"
worktree="$(mktemp -d "$verify_dir/upstream-bump.XXXXXX")"
report_json="$verify_dir/upstream-bump-report.json"

cleanup() {
    git -C "$root" worktree remove --force "$worktree" 2>/dev/null || rm -rf "$worktree"
}
trap cleanup EXIT

if [[ -z "$bin" ]]; then
    cargo build --quiet --bin poe2lab
    bin="$root/target/debug/poe2lab"
fi

git worktree add --detach --quiet "$worktree" HEAD
ln -s "$root/.runtime" "$worktree/.runtime"
mkdir -p "$worktree/vendor" "$worktree/data"
cp -a "$root/vendor/PathOfBuilding-PoE2" "$worktree/vendor/PathOfBuilding-PoE2"
cp -a "$root/vendor/poe2-skilltree-export" "$worktree/vendor/poe2-skilltree-export"

echo "==> syncing latest upstream in isolated worktree" >&2
if ! timeout 120 "$worktree/scripts/sync-upstream.sh" --update > "$worktree/sync.log" 2>&1; then
    tail -n 5 "$worktree/sync.log" >&2
    echo "upstream download FAILED; main checkout untouched." >&2
    exit 1
fi

echo "==> checking doctor and ingest against candidate upstream" >&2
doctor_ok=1
"$bin" --root "$worktree" doctor --json > "$worktree/doctor.json" 2>"$worktree/doctor.err" || doctor_ok=0
ingest_ok=1
"$bin" --root "$worktree" ingest --json > "$worktree/ingest.json" 2>"$worktree/ingest.err" || ingest_ok=0
regress_ok=1
"$bin" --root "$worktree" regress --json > "$worktree/regress.json" 2>"$worktree/regress.err" || regress_ok=0

live_ok=1
python3 - "$root" "$worktree" "$bin" "$report_json" "$doctor_ok" "$ingest_ok" "$regress_ok" <<'PY' || live_ok=0
import json
import sqlite3
import subprocess
import sys
import tomllib
from pathlib import Path

root = Path(sys.argv[1])
wt = Path(sys.argv[2])
bin_path = sys.argv[3]
report_path = Path(sys.argv[4])
doctor_ok = sys.argv[5] == "1"
ingest_ok = sys.argv[6] == "1"
regress_ok = sys.argv[7] == "1"

def load_lock(p: Path) -> dict:
    return tomllib.loads((p / "vendor.lock").read_text(encoding="utf-8"))

def db_coverage(db_path: Path) -> dict:
    if not db_path.is_file():
        return {}
    conn = sqlite3.connect(db_path)
    rows = conn.execute("SELECT kind, status, COUNT(*) FROM coverage GROUP BY kind, status").fetchall()
    conn.close()
    out: dict = {}
    for kind, status, count in rows:
        out.setdefault(kind, {})[status] = count
    return out

def eval_spec(ws_root: Path, spec_path: Path, milestone: str) -> dict | None:
    proc = subprocess.run(
        [bin_path, "--root", str(ws_root), "eval", str(spec_path), "--milestone", milestone, "--json"],
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        return {"error": (proc.stderr or proc.stdout).strip()[:300]}
    data = json.loads(proc.stdout)
    outputs = data.get("outputs") or {}
    cov = data.get("coverage") or {}
    unparsed = 0
    for section in ("passives", "items", "gems"):
        for entry in cov.get(section) or []:
            unparsed += len(entry.get("unparsed_lines") or []) + len(entry.get("partial_lines") or [])
    return {
        "combined_dps": outputs.get("CombinedDPS"),
        "full_dps": outputs.get("FullDPS"),
        "total_ehp": outputs.get("TotalEHP"),
        "life": outputs.get("Life"),
        "energy_shield": outputs.get("EnergyShield"),
        "phys_max_hit": outputs.get("PhysicalMaximumHitTaken"),
        "unparsed_lines": unparsed,
    }

old_lock = load_lock(root)
new_lock = load_lock(wt)
old_cov = db_coverage(root / "data/poe2.db")
new_cov = db_coverage(wt / "data/poe2.db")

cov_delta = {}
for kind in sorted(set(old_cov) | set(new_cov)):
    cov_delta[kind] = {}
    for status in ("full", "partial", "none"):
        before = old_cov.get(kind, {}).get(status, 0)
        after = new_cov.get(kind, {}).get(status, 0)
        if before != after:
            cov_delta[kind][status] = {"before": before, "after": after, "delta": after - before}
    if not cov_delta[kind]:
        cov_delta.pop(kind)

superseded_overlays = []
if ingest_ok and (wt / "ingest.json").is_file():
    try:
        ij = json.loads((wt / "ingest.json").read_text(encoding="utf-8"))
        superseded_overlays = list((ij.get("overlay") or {}).get("superseded_ids") or [])
    except json.JSONDecodeError:
        superseded_overlays = []

live_diffs = []
for char_file in sorted((root / "builds").glob("*/character.toml")):
    meta = tomllib.loads(char_file.read_text(encoding="utf-8"))
    if meta.get("archived"):
        continue
    slug = meta.get("slug") or char_file.parent.name
    milestone = meta.get("current_milestone") or "endgame"
    spec_name = meta.get("active_spec") or "spec.toml"
    spec_path = char_file.parent / spec_name
    if not spec_path.is_file():
        continue
    before = eval_spec(root, spec_path, milestone)
    after = eval_spec(wt, spec_path, milestone) if doctor_ok and ingest_ok else None
    live_diffs.append({"slug": slug, "milestone": milestone, "before": before, "after": after})

broken_live = [
    d["slug"] for d in live_diffs
    if "error" in (d["after"] or {}) and "error" not in d["before"]
]

regress_summary = {}
if (wt / "regress.json").is_file() and (wt / "regress.json").stat().st_size > 0:
    try:
        rj = json.loads((wt / "regress.json").read_text(encoding="utf-8"))
        regress_summary = {
            "ok": rj.get("ok"),
            "passed": rj.get("passed_fixtures"),
            "failed": rj.get("failed_fixtures"),
        }
    except json.JSONDecodeError:
        regress_summary = {"ok": False}

report = {
    "doctor_ok": doctor_ok,
    "ingest_ok": ingest_ok,
    "regress_ok": regress_ok,
    "live_ok": not broken_live,
    "pob2_rev": {"before": old_lock["pob2"]["rev"], "after": new_lock["pob2"]["rev"]},
    "skilltree_rev": {"before": old_lock["skilltree"]["rev"], "after": new_lock["skilltree"]["rev"]},
    "coverage_delta": cov_delta,
    "superseded_overlays": superseded_overlays,
    "regress": regress_summary,
    "live_characters": live_diffs,
}
report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

print(f"pob2:      {report['pob2_rev']['before'][:12]} -> {report['pob2_rev']['after'][:12]}")
print(f"skilltree: {report['skilltree_rev']['before'][:12]} -> {report['skilltree_rev']['after'][:12]}")
print(f"gates:     doctor={'OK' if doctor_ok else 'FAIL'}  ingest={'OK' if ingest_ok else 'FAIL'}  regress={'OK' if regress_ok else 'DIFF/FAIL'}")
if cov_delta:
    print("coverage delta:")
    for kind, statuses in cov_delta.items():
        parts = [f"{s}:{v['delta']:+d} ({v['before']}->{v['after']})" for s, v in statuses.items()]
        print(f"  {kind}: {', '.join(parts)}")
else:
    print("coverage delta: none")
for item in live_diffs:
    b, a = item["before"] or {}, item["after"] or {}
    print(
        f"character {item['slug']} ({item['milestone']}): "
        f"DPS {b.get('combined_dps')}->{a.get('combined_dps')} | "
        f"EHP {b.get('total_ehp')}->{a.get('total_ehp')} | "
        f"unparsed {b.get('unparsed_lines')}->{a.get('unparsed_lines')}"
    )
for item in live_diffs:
    if item["slug"] in broken_live:
        print(f"character {item['slug']} no longer evaluates: {item['after']['error']}")
print(f"full report: {report_path}")
sys.exit(1 if broken_live else 0)
PY

if ((doctor_ok == 0 || ingest_ok == 0 || live_ok == 0)); then
    echo "upstream qualification FAILED (doctor=$doctor_ok ingest=$ingest_ok live=$live_ok); main checkout untouched." >&2
    exit 1
fi

if ((apply_mode)); then
    pob2_dir="$root/vendor/PathOfBuilding-PoE2"
    tree_dir="$root/vendor/poe2-skilltree-export"
    pob2_before="$(git -C "$pob2_dir" rev-parse HEAD)"
    tree_before="$(git -C "$tree_dir" rev-parse HEAD)"
    cp "$root/vendor.lock" "$worktree/vendor.lock.before"
    cp "$worktree/vendor.lock" "$root/vendor.lock"
    if ! { timeout 120 "$root/scripts/sync-upstream.sh" && "$bin" --root "$root" ingest --json > /dev/null; }; then
        cp "$worktree/vendor.lock.before" "$root/vendor.lock"
        git -C "$pob2_dir" checkout -q -f --detach "$pob2_before"
        git -C "$tree_dir" checkout -q -f --detach "$tree_before"
        echo "applying upstream FAILED; restored the previous pins." >&2
        exit 1
    fi
    python3 - "$root" "$verify_dir/upstream-applied-lock.json" <<'PY'
import datetime, hashlib, json, subprocess, sys, tomllib
from pathlib import Path
root = Path(sys.argv[1])
marker = Path(sys.argv[2])
lock_path = root / "vendor.lock"
dirty = subprocess.run(["git", "-C", str(root), "diff", "--quiet", "--", "vendor.lock"]).returncode != 0
if not dirty:
    marker.unlink(missing_ok=True)
else:
    data = lock_path.read_bytes()
    lock = tomllib.loads(data.decode("utf-8"))
    marker.parent.mkdir(parents=True, exist_ok=True)
    marker.write_text(json.dumps({
        "vendor_lock_sha256": hashlib.sha256(data).hexdigest(),
        "pob2_rev": (lock.get("pob2") or {}).get("rev", ""),
        "skilltree_rev": (lock.get("skilltree") or {}).get("rev", ""),
        "applied_at": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    }) + "\n", encoding="utf-8")
PY
    echo "applied updated vendor.lock and rebuilt data/poe2.db."
    if ((regress_ok == 0)); then
        echo "note: regress baselines shifted; inspect $report_json and run 'cargo run -- regress --update-baseline' if expected."
    fi
else
    echo "dry-run complete; main checkout untouched. Run 'scripts/bump-upstream.sh --apply' to adopt."
fi
