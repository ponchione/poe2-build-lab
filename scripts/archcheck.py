#!/usr/bin/env -S uv run --quiet --script
# /// script
# requires-python = ">=3.12"
# dependencies = ["pyyaml==6.0.2"]
# ///
import argparse
import os
import re
import subprocess
import sys
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
PRIMITIVES_FILE = ROOT / "docs/architecture/primitives.yaml"
RATCHETS_FILE = ROOT / "docs/architecture/ratchets.yaml"
ADR_DIR = ROOT / "docs/adr"

ALLOW_ATTR_RE = re.compile(r"#!?\[allow\(")


def set_root(root: Path) -> None:
    global ROOT, PRIMITIVES_FILE, RATCHETS_FILE, ADR_DIR
    ROOT = root.resolve()
    PRIMITIVES_FILE = ROOT / "docs/architecture/primitives.yaml"
    RATCHETS_FILE = ROOT / "docs/architecture/ratchets.yaml"
    ADR_DIR = ROOT / "docs/adr"

LAYER_ORDER = {"L0": 0, "L1": 1, "L2": 2, "L3": 3, "L4": 4}
REVERSIBILITY_VALUES = {"one_way_door", "two_way_door"}
ADR_STATUSES = {"proposed", "accepted", "superseded", "deprecated"}
PRIMITIVE_ID_RE = re.compile(r"^[a-z0-9][a-z0-9-]*$")
ADR_ID_RE = re.compile(r"^ADR-(\d{4})$")
ADR_FILE_RE = re.compile(r"^(\d{4})-[a-z0-9-]+\.md$")
DATE_RE = re.compile(r"^\d{4}-\d{2}-\d{2}$")

RUST_MOD_LAYER = {
    "config": 0,
    "buildspec": 0,
    "logging": 0,
    "pob": 1,
    "ingest": 1,
    "db": 1,
    "tree": 1,
    "eval": 2,
    "regress": 2,
    "guardrails": 2,
    "synergy": 2,
    "optimizer": 3,
    "export": 3,
    "character": 3,
    "copilot": 3,
    "cli": 4,
    "mcp": 4,
    "ui": 4,
    "doctor": 4,
    "lib": 4,
    "main": 4,
}

COVERAGE_ROOTS = ("src", "lua", "web", "profiles", "overlays")
DOC_PATH_DOCS = ("AGENTS.md", "README.md")
DOC_IGNORED_PREFIXES = ("vendor/", ".runtime/", "data/", "builds/", "target/")
DOC_TRACKED_PREFIXES = (
    "src/",
    "lua/",
    "web/",
    "scripts/",
    "docs/",
    "profiles/",
    "overlays/",
    "tests/",
    ".agents/",
    ".claude/",
)
DOC_TRACKED_EXACT = {"Makefile", "Cargo.toml", "vendor.lock", "rustfmt.toml", "AGENTS.md", "README.md"}
NON_WEB_API_ROUTES = {"/api/diagnostics", "/api/logs"}


def glob_to_regex(pattern: str) -> re.Pattern:
    escaped = []
    i = 0
    n = len(pattern)
    while i < n:
        ch = pattern[i]
        if ch == "*" and i + 1 < n and pattern[i + 1] == "*":
            if i + 2 < n and pattern[i + 2] == "/":
                escaped.append("(?:.*/)?")
                i += 3
            else:
                escaped.append(".*")
                i += 2
        elif ch == "*":
            escaped.append("[^/]*")
            i += 1
        elif ch == "?":
            escaped.append("[^/]")
            i += 1
        elif ch == "{":
            end = pattern.find("}", i)
            if end != -1:
                opts = pattern[i + 1 : end].split(",")
                escaped.append("(?:" + "|".join(re.escape(o) for o in opts) + ")")
                i = end + 1
            else:
                escaped.append(re.escape(ch))
                i += 1
        else:
            escaped.append(re.escape(ch))
            i += 1
    return re.compile("^" + "".join(escaped) + "$")


def match_glob(path: str, pattern: str) -> bool:
    return bool(glob_to_regex(pattern).match(path))


def match_any(path: str, patterns: list[str]) -> bool:
    return any(match_glob(path, pat) for pat in patterns)


def all_repo_files() -> list[str]:
    files = []
    skip = {".git", "target", "vendor", ".runtime", "data", "builds", ".worktrees", "node_modules"}
    for root, dirs, names in os.walk(ROOT):
        dirs[:] = [d for d in dirs if d not in skip]
        rel_root = Path(root).relative_to(ROOT)
        for name in names:
            rel = str(rel_root / name) if str(rel_root) != "." else name
            files.append(rel.replace("\\", "/"))
    return sorted(files)


def parse_adr_frontmatter(path: Path) -> tuple[dict, str, list[str]]:
    errors = []
    text = path.read_text(encoding="utf-8")
    lines = text.splitlines()
    if not lines or lines[0].strip() != "---":
        return {}, text, [f"{path.relative_to(ROOT)}: missing YAML frontmatter opening ---"]
    end_idx = None
    for idx in range(1, len(lines)):
        if lines[idx].strip() == "---":
            end_idx = idx
            break
    if end_idx is None:
        return {}, text, [f"{path.relative_to(ROOT)}: missing YAML frontmatter closing ---"]
    raw_yaml = "\n".join(lines[1:end_idx])
    data = yaml.safe_load(raw_yaml) or {}
    if not isinstance(data, dict):
        errors.append(f"{path.relative_to(ROOT)}: frontmatter must be a mapping")
        return {}, text, errors
    body = "\n".join(lines[end_idx + 1 :])
    return data, body, errors


def detect_cycle(graph: dict[str, list[str]]) -> list[str]:
    state: dict[str, int] = {}
    errors = []

    def visit(node: str, stack: list[str]) -> None:
        state[node] = 1
        for nxt in graph.get(node, []):
            if nxt not in graph:
                continue
            if state.get(nxt) == 1:
                cycle = " -> ".join(stack[stack.index(nxt) :] + [nxt])
                errors.append(f"cycle detected: {cycle}")
            elif state.get(nxt, 0) == 0:
                visit(nxt, stack + [nxt])
        state[node] = 2

    for node in sorted(graph):
        if state.get(node, 0) == 0:
            visit(node, [node])
    return errors


def check_archmap(repo_files: list[str]) -> tuple[dict, dict, list[str]]:
    errors: list[str] = []
    if not PRIMITIVES_FILE.is_file():
        return {}, {}, ["missing docs/architecture/primitives.yaml"]
    raw = yaml.safe_load(PRIMITIVES_FILE.read_text(encoding="utf-8"))
    if not isinstance(raw, dict) or raw.get("version") != 1:
        errors.append("primitives.yaml: version must be 1")
    prims_list = raw.get("primitives") if isinstance(raw, dict) else None
    if not isinstance(prims_list, list) or not prims_list:
        return {}, {}, errors + ["primitives.yaml: primitives must be a non-empty list"]

    primitives: dict[str, dict] = {}
    for entry in prims_list:
        pid = entry.get("id", "")
        if not isinstance(pid, str) or not PRIMITIVE_ID_RE.match(pid):
            errors.append(f"primitives.yaml: invalid primitive id {pid!r}")
            continue
        if pid in primitives:
            errors.append(f"primitives.yaml: duplicate primitive id {pid}")
            continue
        primitives[pid] = entry
        if entry.get("layer") not in LAYER_ORDER:
            errors.append(f"primitive {pid}: invalid layer {entry.get('layer')!r}")
        if entry.get("reversibility") not in REVERSIBILITY_VALUES:
            errors.append(f"primitive {pid}: invalid reversibility {entry.get('reversibility')!r}")
        paths = entry.get("paths") or []
        if not paths:
            errors.append(f"primitive {pid}: paths must be non-empty")
        for pat in paths:
            if not any(match_glob(f, pat) for f in repo_files):
                errors.append(f"primitive {pid}: stale glob {pat!r} matches no files")
        ep = entry.get("entrypoint", "")
        if not ep or not (ROOT / ep).exists():
            errors.append(f"primitive {pid}: entrypoint {ep!r} does not exist")
        elif not match_any(ep, paths):
            errors.append(f"primitive {pid}: entrypoint {ep!r} is not covered by its paths")
        if not entry.get("invariants"):
            errors.append(f"primitive {pid}: invariants must be non-empty")

    dep_graph: dict[str, list[str]] = {}
    for pid, entry in primitives.items():
        deps = entry.get("depends_on") or []
        dep_graph[pid] = deps
        src_lvl = LAYER_ORDER.get(entry.get("layer", ""), -1)
        for dep in deps:
            if dep not in primitives:
                errors.append(f"primitive {pid}: unknown depends_on {dep!r}")
                continue
            dst_lvl = LAYER_ORDER.get(primitives[dep].get("layer", ""), -1)
            if dst_lvl > src_lvl:
                errors.append(
                    f"primitive {pid} ({entry.get('layer')}) depends_on higher layer {dep} ({primitives[dep].get('layer')})"
                )
    errors.extend(f"primitives depends_on: {e}" for e in detect_cycle(dep_graph))

    adrs: dict[str, dict] = {}
    if not ADR_DIR.is_dir():
        errors.append("missing docs/adr/ directory")
    else:
        for adr_path in sorted(ADR_DIR.glob("*.md")):
            m = ADR_FILE_RE.match(adr_path.name)
            if not m:
                errors.append(f"docs/adr/{adr_path.name}: filename must match NNNN-slug.md")
                continue
            file_num = m.group(1)
            data, _body, fm_errors = parse_adr_frontmatter(adr_path)
            errors.extend(fm_errors)
            aid = data.get("id", "")
            am = ADR_ID_RE.match(aid) if isinstance(aid, str) else None
            if not am or am.group(1) != file_num:
                errors.append(f"docs/adr/{adr_path.name}: id {aid!r} must match filename ADR-{file_num}")
                continue
            if aid in adrs:
                errors.append(f"duplicate ADR id {aid}")
                continue
            data["_path"] = str(adr_path.relative_to(ROOT))
            adrs[aid] = data
            if data.get("status") not in ADR_STATUSES:
                errors.append(f"{aid}: invalid status {data.get('status')!r}")
            date_val = str(data.get("date", ""))
            if not DATE_RE.match(date_val):
                errors.append(f"{aid}: invalid date {date_val!r}")
            if data.get("reversibility") not in REVERSIBILITY_VALUES:
                errors.append(f"{aid}: invalid reversibility {data.get('reversibility')!r}")
            for pat in data.get("applies_to") or []:
                if not any(match_glob(f, pat) for f in repo_files):
                    errors.append(f"{aid}: stale applies_to glob {pat!r} matches no files")
            for rule in data.get("forbid_patterns") or []:
                try:
                    re.compile(rule["pattern"])
                except Exception as exc:
                    errors.append(f"{aid}: invalid forbid_patterns regex {rule!r}: {exc}")

    sup_graph: dict[str, list[str]] = {}
    for aid, data in adrs.items():
        sup_graph[aid] = list(data.get("supersedes") or [])
        for old_id in sup_graph[aid]:
            if old_id not in adrs:
                errors.append(f"{aid}: supersedes unknown {old_id}")
            elif adrs[old_id].get("status") != "superseded":
                errors.append(f"{aid}: supersedes {old_id} whose status is not superseded")
        for pid in data.get("primitives") or []:
            if pid not in primitives:
                errors.append(f"{aid}: references unknown primitive {pid!r}")
            elif data.get("status") == "accepted" and aid not in (primitives[pid].get("adrs") or []):
                errors.append(f"{aid}: accepted ADR targets primitive {pid} but {pid}.adrs does not link back")
    errors.extend(f"adr supersedes: {e}" for e in detect_cycle(sup_graph))

    for pid, entry in primitives.items():
        for aid in entry.get("adrs") or []:
            if aid not in adrs:
                errors.append(f"primitive {pid}: links unknown ADR {aid}")
                continue
            if adrs[aid].get("status") in {"superseded", "deprecated"}:
                errors.append(f"primitive {pid}: links {adrs[aid]['status']} ADR {aid}")
            adr_prims = adrs[aid].get("primitives") or []
            if adr_prims and pid not in adr_prims:
                errors.append(f"primitive {pid}: links {aid} but {aid}.primitives does not link back")

    all_prim_patterns = [pat for entry in primitives.values() for pat in (entry.get("paths") or [])]
    for f in repo_files:
        if any(f.startswith(root + "/") for root in COVERAGE_ROOTS):
            if f.endswith(".test.mjs") or f.endswith(".test.js"):
                continue
            if not match_any(f, all_prim_patterns):
                errors.append(f"uncovered source file not mapped in primitives.yaml: {f}")

    return primitives, adrs, errors


def observed_rust_layer_edges() -> tuple[set[str], list[str]]:
    errors: list[str] = []
    observed: set[str] = set()
    src_dir = ROOT / "src"
    if not src_dir.is_dir():
        return observed, errors
    for p in sorted(src_dir.rglob("*.rs")):
        rel = str(p.relative_to(ROOT)).replace("\\", "/")
        text = p.read_text(encoding="utf-8")
        prod = re.split(r"(?m)^#\[cfg\(test\)\]", text, maxsplit=1)[0]
        if rel.startswith("src/tree/weapon_set/"):
            sl = 3
        else:
            mod = Path(rel).parts[1].removesuffix(".rs")
            if mod not in RUST_MOD_LAYER:
                errors.append(f"unlayered Rust module: {rel}")
                continue
            sl = RUST_MOD_LAYER[mod]
        for m in re.finditer(r"\bcrate::([a-z_]+)(?:::([a-z_]+))?", prod):
            mod, sub = m.group(1), m.group(2)
            if mod == "tree" and sub == "weapon_set":
                dl, target = 3, "tree::weapon_set"
            elif mod in RUST_MOD_LAYER:
                dl, target = RUST_MOD_LAYER[mod], mod
            else:
                continue
            if dl > sl:
                observed.add(f"{rel} -> {target}")
    return observed, errors


def check_rust_layers(ratchets: dict) -> list[str]:
    allowed = set(ratchets.get("legacy_layer_edges") or [])
    observed, errors = observed_rust_layer_edges()
    for edge in sorted(observed - allowed):
        errors.append(f"upward layer import forbidden: {edge}")
    for stale in sorted(allowed - observed):
        errors.append(
            f"ratchets.yaml: stale legacy_layer_edges entry {stale!r} no longer exists (run 'make tighten-ratchets')"
        )
    return errors


def collect_source_line_counts() -> dict[str, int]:
    counts: dict[str, int] = {}
    exts = {".rs", ".lua", ".js", ".mjs"}
    for root_name in ("src", "lua", "web"):
        base = ROOT / root_name
        if not base.is_dir():
            continue
        for p in sorted(base.rglob("*")):
            if not p.is_file() or p.suffix not in exts:
                continue
            if p.name.endswith(".test.mjs") or p.name.endswith(".test.js"):
                continue
            rel = str(p.relative_to(ROOT)).replace("\\", "/")
            counts[rel] = len(p.read_text(encoding="utf-8").splitlines())
    return counts


def check_file_sizes(ratchets: dict) -> list[str]:
    errors: list[str] = []
    default_cap = int(ratchets.get("max_lines", 450))
    ceilings = ratchets.get("file_lines") or {}
    counts = collect_source_line_counts()
    for rel, count in counts.items():
        cap = int(ceilings.get(rel, default_cap))
        if count > cap:
            errors.append(
                f"file size ratchet exceeded: {rel} has {count} lines (ceiling {cap}; split file instead of growing it)"
            )
        elif rel in ceilings and count <= default_cap:
            errors.append(
                f"ratchets.yaml: {rel} is now {count} lines (<= max_lines {default_cap}); remove it with 'make tighten-ratchets'"
            )
        elif rel in ceilings and count < cap:
            errors.append(
                f"ratchets.yaml: {rel} shrank to {count} lines (ceiling {cap}); lock it in with 'make tighten-ratchets'"
            )
    for stale in sorted(set(ceilings) - set(counts)):
        errors.append(f"ratchets.yaml: stale file_lines entry {stale!r} no longer exists (run 'make tighten-ratchets')")
    return errors


def count_allow_attributes() -> int:
    src_dir = ROOT / "src"
    if not src_dir.is_dir():
        return 0
    total = 0
    for p in sorted(src_dir.rglob("*.rs")):
        total += len(ALLOW_ATTR_RE.findall(p.read_text(encoding="utf-8")))
    return total


def check_allow_attributes(ratchets: dict) -> list[str]:
    if "allow_attributes" not in ratchets:
        return []
    cap = int(ratchets["allow_attributes"])
    actual = count_allow_attributes()
    if actual > cap:
        return [
            f"allow_attributes ratchet exceeded: src/ has {actual} #[allow(...)] attributes (ceiling {cap}); remove suppressions instead of adding them"
        ]
    if actual < cap:
        return [
            f"ratchets.yaml: allow_attributes shrank to {actual} (ceiling {cap}); lock it in with 'make tighten-ratchets'"
        ]
    return []


def check_ratchet_monotonicity(base: str, head: str | None) -> list[str]:
    rel_ratchets = "docs/architecture/ratchets.yaml"
    rc_old, old_raw = git_opt("show", f"{base}:{rel_ratchets}")
    if rc_old != 0:
        return []
    old = yaml.safe_load(old_raw) or {}
    if head:
        rc_new, new_raw = git_opt("show", f"{head}:{rel_ratchets}")
        if rc_new != 0:
            return ["ratchet regression: docs/architecture/ratchets.yaml cannot be deleted"]
    else:
        if not RATCHETS_FILE.is_file():
            return ["ratchet regression: docs/architecture/ratchets.yaml cannot be deleted"]
        new_raw = RATCHETS_FILE.read_text(encoding="utf-8")
    new = yaml.safe_load(new_raw) or {}
    errors: list[str] = []
    old_max = int(old.get("max_lines", 450))
    new_max = int(new.get("max_lines", 450))
    if new_max > old_max:
        errors.append(f"ratchet regression: max_lines raised {old_max} -> {new_max}; ceilings can only move down")
    if "allow_attributes" in old:
        if "allow_attributes" not in new:
            errors.append("ratchet regression: allow_attributes cannot be removed from ratchets.yaml")
        elif int(new["allow_attributes"]) > int(old["allow_attributes"]):
            errors.append(
                f"ratchet regression: allow_attributes raised {old['allow_attributes']} -> {new['allow_attributes']}; ceilings can only move down"
            )
    old_files = old.get("file_lines") or {}
    new_files = new.get("file_lines") or {}
    for rel, new_cap in sorted(new_files.items()):
        if rel not in old_files:
            errors.append(
                f"ratchet regression: cannot add new oversized-file exemption {rel!r} to ratchets.yaml; split or shrink to <= {old_max} lines"
            )
        elif int(new_cap) > int(old_files[rel]):
            errors.append(
                f"ratchet regression: file_lines[{rel!r}] raised {old_files[rel]} -> {new_cap}; ceilings can only move down"
            )
    old_edges = set(old.get("legacy_layer_edges") or [])
    new_edges = set(new.get("legacy_layer_edges") or [])
    for edge in sorted(new_edges - old_edges):
        errors.append(f"ratchet regression: cannot add new legacy_layer_edges entry {edge!r} to ratchets.yaml")
    return errors


def check_dead_modules() -> list[str]:
    errors: list[str] = []
    src_dir = ROOT / "src"
    if src_dir.is_dir() and (src_dir / "lib.rs").is_file():
        all_rs = {p.resolve() for p in src_dir.rglob("*.rs")}
        roots = [p for p in (src_dir / "lib.rs", src_dir / "main.rs") if p.is_file()]
        mounted: set[Path] = set()
        stack = list(roots)
        while stack:
            cur = stack.pop().resolve()
            if cur in mounted or not cur.is_file():
                continue
            mounted.add(cur)
            pending_path: str | None = None
            for line in cur.read_text(encoding="utf-8").splitlines():
                s = line.strip()
                mp = re.match(r'#\[path\s*=\s*"([^"]+)"\]', s)
                if mp:
                    pending_path = mp.group(1)
                    continue
                mm = re.match(r"(?:pub(?:\([^)]*\))?\s+)?mod\s+([a-zA-Z0-9_]+)\s*;", s)
                if mm:
                    if pending_path:
                        candidates = [cur.parent / pending_path]
                    else:
                        base = cur.parent if cur.name in ("lib.rs", "main.rs", "mod.rs") else cur.with_suffix("")
                        mod_name = mm.group(1)
                        candidates = [base / f"{mod_name}.rs", base / mod_name / "mod.rs"]
                    pending_path = None
                    for cand in candidates:
                        if cand.is_file():
                            stack.append(cand)
                            break
                elif s and not s.startswith("#[") and not s.startswith("///"):
                    pending_path = None
        for orphan in sorted(all_rs - mounted):
            rel = str(orphan.relative_to(ROOT)).replace("\\", "/")
            errors.append(f"dead Rust module not declared from src/lib.rs or src/main.rs: {rel}")

    web_dir = ROOT / "web"
    app_js = web_dir / "app.js"
    if web_dir.is_dir() and app_js.is_file():
        prod_js = {p.resolve() for p in web_dir.rglob("*.js") if not p.name.endswith(".test.js")}
        reached: set[Path] = set()
        stack = [app_js]
        import_re = re.compile(r"""(?:from\s+|import\s*\(\s*)['"](\.[^'"]+)['"]""")
        while stack:
            cur = stack.pop().resolve()
            if cur in reached or not cur.is_file():
                continue
            reached.add(cur)
            for m in import_re.finditer(cur.read_text(encoding="utf-8")):
                target = (cur.parent / m.group(1)).resolve()
                if target.is_file():
                    stack.append(target)
        for orphan in sorted(prod_js - reached):
            rel = str(orphan.relative_to(ROOT)).replace("\\", "/")
            errors.append(f"dead web module unreachable from web/app.js: {rel}")

    return errors


def tighten_ratchets() -> int:
    if not RATCHETS_FILE.is_file():
        print("archcheck: missing docs/architecture/ratchets.yaml", file=sys.stderr)
        return 1
    ratchets = yaml.safe_load(RATCHETS_FILE.read_text(encoding="utf-8")) or {}
    version = int(ratchets.get("version", 1))
    max_lines = int(ratchets.get("max_lines", 450))
    counts = collect_source_line_counts()
    old_files = ratchets.get("file_lines") or {}
    new_files: dict[str, int] = {}
    changes: list[str] = []
    for rel, old_cap in sorted(old_files.items()):
        old_int = int(old_cap)
        if rel not in counts:
            changes.append(f"removed stale {rel}")
            continue
        actual = counts[rel]
        if actual <= max_lines:
            changes.append(f"graduated {rel} ({actual} <= {max_lines})")
            continue
        tight = min(old_int, actual)
        if tight < old_int:
            changes.append(f"tightened {rel}: {old_int} -> {tight}")
        new_files[rel] = tight

    has_allow = "allow_attributes" in ratchets
    new_allow: int | None = None
    if has_allow:
        old_allow = int(ratchets["allow_attributes"])
        actual_allow = count_allow_attributes()
        new_allow = min(old_allow, actual_allow)
        if new_allow < old_allow:
            changes.append(f"tightened allow_attributes: {old_allow} -> {new_allow}")

    observed_edges, _ = observed_rust_layer_edges()
    old_edges = list(ratchets.get("legacy_layer_edges") or [])
    new_edges = sorted(set(old_edges) & observed_edges)
    for dropped in sorted(set(old_edges) - set(new_edges)):
        changes.append(f"removed stale legacy_layer_edges {dropped}")

    out_lines = [f"version: {version}", f"max_lines: {max_lines}"]
    if new_allow is not None:
        out_lines.append(f"allow_attributes: {new_allow}")
    if new_files:
        out_lines.append("file_lines:")
        for rel, cap in sorted(new_files.items()):
            out_lines.append(f"  {rel}: {cap}")
    else:
        out_lines.append("file_lines: {}")
    if new_edges:
        out_lines.append("legacy_layer_edges:")
        for edge in new_edges:
            out_lines.append(f"  - {edge}")
    else:
        out_lines.append("legacy_layer_edges: []")
    RATCHETS_FILE.write_text("\n".join(out_lines) + "\n", encoding="utf-8")
    if changes:
        print("tightened ratchets.yaml: " + "; ".join(changes))
    else:
        print("ratchets.yaml already tight (0 changes)")
    return 0


def normalize_api_route(route: str) -> str:
    route = route.split("?", 1)[0]
    route = re.sub(r"(?<!/)\$\{buildQuery\(.*\)\}$", "", route)
    route = re.sub(r"(?<!/)\$\{[^}]+\}$", "", route)
    route = re.sub(r"\$\{[^}]+\}", ":param", route)
    route = re.sub(r"\{[^}]+\}", ":param", route)
    route = re.sub(r":[a-zA-Z_][a-zA-Z0-9_]*", ":param", route)
    return route.rstrip("/")


def check_web_api_seam() -> list[str]:
    errors: list[str] = []
    server_rs = ROOT / "src/ui/server.rs"
    if not server_rs.is_file():
        return errors
    server_text = server_rs.read_text(encoding="utf-8")
    rust_routes = {
        normalize_api_route("/api" + m.group(1))
        for m in re.finditer(r'\.route\(\s*"(/[^"]+)"', server_text)
    }
    js_routes: set[str] = set()
    route_re = re.compile(
        r"""(?:requestJson|companionRequestJson|EventSourceCtor|apiUrl)\(\s*['"`](/api/(?:[^'"`\\]|\\.)+)['"`]|CLIENT_LOG_ENDPOINT\s*=\s*['"`](/api/(?:[^'"`\\]|\\.)+)['"`]"""
    )
    for rel in ("web/api.js", "web/companion_api.js", "web/client_log.js"):
        js_file = ROOT / rel
        if not js_file.is_file():
            continue
        for m in route_re.finditer(js_file.read_text(encoding="utf-8")):
            raw_route = m.group(1) or m.group(2)
            js_routes.add(normalize_api_route(raw_route))
    for route in sorted(js_routes - rust_routes):
        errors.append(f"web client fetches {route!r} which is not registered in src/ui/server.rs")
    for route in sorted(rust_routes - js_routes - NON_WEB_API_ROUTES):
        errors.append(
            f"src/ui/server.rs registers orphan route {route!r} not fetched by web/ (delete dead endpoint)"
        )
    return errors


def check_skills() -> list[str]:
    errors: list[str] = []
    for root_name in (".agents/skills", ".claude/skills"):
        base = ROOT / root_name
        if not base.is_dir():
            continue
        for skill_dir in sorted(base.iterdir()):
            if skill_dir.is_symlink() and not skill_dir.exists():
                errors.append(f"{root_name}/{skill_dir.name}: dangling skill symlink")
                continue
            if not skill_dir.is_dir():
                continue
            skill_file = skill_dir / "SKILL.md"
            if skill_file.is_symlink() and not skill_file.exists():
                errors.append(f"{root_name}/{skill_dir.name}/SKILL.md: dangling symlink")
                continue
            if not skill_file.is_file():
                errors.append(f"{root_name}/{skill_dir.name}: missing SKILL.md")
                continue
            resolved = skill_file.resolve()
            if not resolved.is_relative_to(ROOT):
                errors.append(f"{root_name}/{skill_dir.name}/SKILL.md: resolves outside repository")
                continue
            data, _body, fm_errors = parse_adr_frontmatter(skill_file)
            errors.extend(fm_errors)
            name = data.get("name")
            if not isinstance(name, str) or name.strip() != skill_dir.name:
                errors.append(
                    f"{root_name}/{skill_dir.name}/SKILL.md: frontmatter name {name!r} must match directory {skill_dir.name!r}"
                )
            desc = data.get("description")
            if not isinstance(desc, str) or not desc.strip():
                errors.append(f"{root_name}/{skill_dir.name}/SKILL.md: missing frontmatter description")
    return errors


def check_doc_paths() -> list[str]:
    errors: list[str] = []
    doc_files = [ROOT / p for p in DOC_PATH_DOCS if (ROOT / p).is_file()]
    if ADR_DIR.is_dir():
        doc_files.extend(sorted(ADR_DIR.glob("*.md")))
    for doc in doc_files:
        text = doc.read_text(encoding="utf-8")
        for m in re.finditer(r"`([^`\n]+)`", text):
            token = m.group(1).strip()
            if " " in token or "*" in token or "<" in token or ">" in token or "{" in token:
                continue
            token = token.split("#", 1)[0]
            if token.startswith("./"):
                token = token[2:]
            if any(token.startswith(p) for p in DOC_IGNORED_PREFIXES):
                continue
            if token in DOC_TRACKED_EXACT or any(token.startswith(p) for p in DOC_TRACKED_PREFIXES):
                candidate = ROOT / token.rstrip("/")
                if not candidate.exists():
                    errors.append(f"{doc.relative_to(ROOT)}: stale repo path `{token}` does not exist")
    return errors


def git(*args: str) -> str:
    return subprocess.run(["git", *args], cwd=ROOT, check=True, capture_output=True, text=True).stdout


def git_opt(*args: str) -> tuple[int, str]:
    proc = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True)
    return proc.returncode, proc.stdout


def added_lines_by_file(base: str, head: str | None) -> dict[str, list[tuple[int, str]]]:
    cmd = ["-c", "core.quotePath=false", "diff", "-U0", "--no-renames", base]
    if head:
        cmd.append(head)
    diff = git(*cmd)
    result: dict[str, list[tuple[int, str]]] = {}
    cur_file: str | None = None
    cur_line = 0
    for raw in diff.splitlines():
        if raw.startswith("+++ b/"):
            cur_file = raw[6:]
            result.setdefault(cur_file, [])
        elif raw.startswith("+++ /dev/null"):
            cur_file = None
        elif raw.startswith("@@ "):
            m = re.search(r"\+(\d+)", raw)
            cur_line = int(m.group(1)) if m else 0
        elif raw.startswith("+") and not raw.startswith("+++") and cur_file:
            result[cur_file].append((cur_line, raw[1:]))
            cur_line += 1
    if not head:
        untracked = git("-c", "core.quotePath=false", "ls-files", "--others", "--exclude-standard").splitlines()
        for rel in untracked:
            p = ROOT / rel
            if p.is_file():
                try:
                    lines = p.read_text(encoding="utf-8").splitlines()
                except UnicodeDecodeError:
                    continue
                result[rel] = [(idx + 1, line) for idx, line in enumerate(lines)]
    return result


def check_forbid_patterns(base: str, head: str | None, primitives: dict, adrs: dict) -> list[str]:
    errors: list[str] = []
    added = added_lines_by_file(base, head)
    for rel, lines in added.items():
        if (
            rel.startswith("docs/adr/")
            or rel in {"scripts/archcheck.py", "scripts/archcheck_test.py"}
            or rel.startswith("scripts/strip-comments-fixtures/")
        ):
            continue
        for aid, data in adrs.items():
            if data.get("status") != "accepted":
                continue
            rules = data.get("forbid_patterns") or []
            if not rules:
                continue
            scope = list(data.get("applies_to") or [])
            for pid in data.get("primitives") or []:
                scope.extend(primitives.get(pid, {}).get("paths") or [])
            if scope and not match_any(rel, scope):
                continue
            for rule in rules:
                rpaths = rule.get("paths")
                if rpaths and not match_any(rel, rpaths):
                    continue
                rx = re.compile(rule["pattern"])
                for lineno, content in lines:
                    if rx.search(content):
                        errors.append(f"{rel}:{lineno}: violates {aid} forbid_pattern: {rule['message']}")
    return errors


def count_tests(rel: str, text: str) -> tuple[int, int]:
    if rel.endswith(".rs"):
        tests = len(re.findall(r"(?m)^\s*#\[(?:tokio::)?test\b", text))
        skips = len(re.findall(r"(?m)^\s*#\[ignore\b", text))
        return tests, skips
    if rel.endswith(".mjs") or rel.endswith(".js"):
        tests = len(re.findall(r"\btest\s*\(", text))
        skips = len(re.findall(r"\b(?:test|it|describe)\.(?:skip|only)\s*\(", text))
        return tests, skips
    return 0, 0


def check_test_integrity(base: str, head: str | None) -> list[str]:
    if os.environ.get("POE2LAB_ALLOW_TEST_REMOVAL") == "1":
        return []
    errors: list[str] = []
    diff_args = ["-c", "core.quotePath=false", "diff", "--name-status", "--no-renames", base]
    if head:
        diff_args.append(head)
    status_lines = git(*diff_args).splitlines()
    for line in status_lines:
        parts = line.split("\t")
        if len(parts) < 2:
            continue
        code, rel = parts[0], parts[1]
        is_test_file = (rel.startswith("tests/") and rel.endswith(".rs")) or rel == "web/ui.test.mjs"
        if not is_test_file:
            continue
        if code == "D":
            errors.append(f"test-integrity: deleted test file {rel} (set POE2LAB_ALLOW_TEST_REMOVAL=1 to override)")
            continue
        rc_old, old_text = git_opt("show", f"{base}:{rel}")
        if rc_old != 0:
            continue
        if head:
            rc_new, new_text = git_opt("show", f"{head}:{rel}")
            if rc_new != 0:
                continue
        else:
            p = ROOT / rel
            if not p.is_file():
                continue
            new_text = p.read_text(encoding="utf-8")
        old_tests, old_skips = count_tests(rel, old_text)
        new_tests, new_skips = count_tests(rel, new_text)
        if new_tests < old_tests:
            errors.append(f"test-integrity: {rel} test count dropped {old_tests} -> {new_tests}")
        if new_skips > old_skips:
            errors.append(f"test-integrity: {rel} added skip/ignore directives ({old_skips} -> {new_skips})")
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description="Validate primitives, ADRs, layers, ratchets, seams, and test integrity.")
    parser.add_argument("--base", help="Base git rev for diff-scoped forbid_patterns, ratchet monotonicity, and test-integrity checks")
    parser.add_argument("--head", help="Optional head git rev (defaults to working tree)")
    parser.add_argument("--root", type=Path, help="Optional repository root override")
    parser.add_argument("--tighten", action="store_true", help="Tighten docs/architecture/ratchets.yaml to lock in reductions")
    args = parser.parse_args()

    if args.root:
        set_root(args.root)
    if args.tighten:
        return tighten_ratchets()

    repo_files = all_repo_files()
    ratchets = yaml.safe_load(RATCHETS_FILE.read_text(encoding="utf-8")) if RATCHETS_FILE.is_file() else {}
    primitives, adrs, errors = check_archmap(repo_files)
    errors.extend(check_rust_layers(ratchets))
    errors.extend(check_file_sizes(ratchets))
    errors.extend(check_allow_attributes(ratchets))
    errors.extend(check_web_api_seam())
    errors.extend(check_dead_modules())
    errors.extend(check_skills())
    errors.extend(check_doc_paths())
    if args.base:
        errors.extend(check_ratchet_monotonicity(args.base, args.head))
        errors.extend(check_forbid_patterns(args.base, args.head, primitives, adrs))
        errors.extend(check_test_integrity(args.base, args.head))

    if errors:
        for err in errors:
            print(f"archcheck: {err}", file=sys.stderr)
        print(f"\narchcheck FAILED with {len(errors)} violation(s).", file=sys.stderr)
        return 1
    print(f"archcheck passed ({len(primitives)} primitives, {len(adrs)} ADRs, 0 violations)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
