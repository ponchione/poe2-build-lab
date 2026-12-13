#!/usr/bin/env -S uv run --quiet --script
# /// script
# requires-python = ">=3.12"
# dependencies = ["tree-sitter==0.25.2", "tree-sitter-language-pack==1.22.1"]
# ///
import argparse
import json
import re
import shutil
import subprocess
import sys
from collections import Counter
from dataclasses import dataclass
from pathlib import Path

from tree_sitter_language_pack import get_parser

ROOT = Path(__file__).resolve().parent.parent

LANGUAGES = {
    ".rs": "rust",
    ".lua": "lua",
    ".py": "python",
    ".js": "javascript",
    ".mjs": "javascript",
    ".cjs": "javascript",
    ".ts": "typescript",
    ".sh": "bash",
}
COMMENT_NODES = {"comment", "line_comment", "block_comment"}
SKIPPED_DIRS = (
    "vendor/",
    ".runtime/",
    "target/",
    "data/",
    "builds/",
    "scripts/strip-comments-fixtures/",
)
SWEEP_EXCLUDED = ("vendor/", ".runtime/", "target/", "data/", "builds/")
GENERATED_MARKER = re.compile(rb"DO NOT EDIT|Do not hand-edit|@generated", re.IGNORECASE)
PEP723_BLOCK = re.compile(rb"(?m)^# /// [a-zA-Z0-9-]+$\s(?:^#(?:| .*)$\s)+^# ///$")
DIRECTIVES = re.compile(
    "|".join(
        [
            r"^#!",
            r"^///(?:[^/]|$)",
            r"^//!",
            r"^/\*\*(?!\*|/)",
            r"^/\*!",
            r"^//\s*SAFETY:",
            r"^--\s*luacheck:",
            r"^---@(param|return|type|class|field|alias|diagnostic|meta|overload|generic)\b",
            r"^#\s*(noqa\b|type:\s*ignore|pragma\b|pyright:|mypy:|fmt:\s*(off|on|skip)|ruff:|isort:)",
            r"^#.*-\*-\s*coding[:=]",
            r"^#\s*shellcheck\s",
            r"^(//|/\*)\s*eslint-(disable|enable)",
            r"^//\s*@ts-",
            r"^(//|/\*)\s*prettier-ignore",
            r"^(//|/\*)\s*(istanbul|c8|v8)\s+ignore",
            r"^/\*\*\s*@(type|satisfies)\s*\{.*\}\s*\*/$",
        ]
    )
)


@dataclass
class Comment:
    start: int
    end: int
    line: int
    text: str


SHEBANG_BASH = re.compile(
    rb"^#!\s*(?:/usr/bin/env\s+(?:-S\s+)?(?:ba|da|a|k|z)?sh\b|/(?:usr/)?bin/(?:ba|da|a|k|z)?sh\b)"
)
SHEBANG_PYTHON = re.compile(
    rb"^#!\s*(?:/usr/bin/env\s+(?:-S\s+)?(?:python3?(?:\.\d+)?|uv\s+run)\b|/(?:usr/)?bin/python3?(?:\.\d+)?\b)"
)
SHEBANG_NODE = re.compile(rb"^#!\s*(?:/usr/bin/env\s+(?:-S\s+)?node\b|/(?:usr/)?bin/node\b)")


def language_for(path: str, source: bytes | None = None) -> str | None:
    suffix = Path(path).suffix
    if suffix:
        return LANGUAGES.get(suffix)
    if source is None:
        return None
    first_line = source.split(b"\n", 1)[0].rstrip(b"\r")
    if SHEBANG_BASH.match(first_line):
        return "bash"
    if SHEBANG_PYTHON.match(first_line):
        return "python"
    if SHEBANG_NODE.match(first_line):
        return "javascript"
    return None


def is_generated(source: bytes) -> bool:
    return bool(GENERATED_MARKER.search(b"\n".join(source.split(b"\n", 5)[:5])))


def parse_errors(language: str, source: bytes) -> int:
    count = 0
    tree = get_parser(language).parse(source)
    stack = [tree.root_node]
    while stack:
        node = stack.pop()
        count += node.type == "ERROR" or node.is_missing
        stack.extend(node.children)
    return count


def find_comments(language: str, source: bytes, offset: int = 0, row: int = 0) -> list[Comment]:
    found = []
    keep_spans = [m.span() for m in PEP723_BLOCK.finditer(source)] if language == "python" else []

    def add(node):
        start, end = node.start_byte + offset, node.end_byte + offset
        text = node.text.decode("utf-8", errors="replace")
        if DIRECTIVES.search(text) or any(a <= node.start_byte < b for a, b in keep_spans):
            return
        found.append(Comment(start, end, node.start_point.row + row + 1, text))

    tree = get_parser(language).parse(source)
    stack = [tree.root_node]
    while stack:
        node = stack.pop()
        if node.type in COMMENT_NODES:
            add(node)
            continue
        stack.extend(node.children)
    return sorted(found, key=lambda c: c.start)


def line_bounds(source: bytes, start: int, end: int) -> tuple[int, int]:
    line_start = source.rfind(b"\n", 0, start) + 1
    line_end = source.find(b"\n", end)
    return line_start, len(source) if line_end == -1 else line_end


def is_blank(line: bytes) -> bool:
    return not line.strip()


def widen(language: str, source: bytes, cut: list) -> None:
    start, end = cut[0], cut[1]
    prev_start = source.rfind(b"\n", 0, max(start - 1, 0)) + 1
    prev = source[prev_start : start - 1] if start else None
    next_end = source.find(b"\n", end)
    next_end = len(source) if next_end == -1 else next_end
    nxt = source[end:next_end] if end < len(source) else None
    openers = (b"{", b"(", b"[", b":") if language == "python" else (b"{", b"(", b"[")

    if prev is None:
        while end < len(source) and is_blank(source[end : line_bounds(source, end, end)[1]]):
            end = min(line_bounds(source, end, end)[1] + 1, len(source))
    elif is_blank(prev) and nxt is not None and is_blank(nxt):
        end = min(next_end + 1, len(source))
    elif is_blank(prev) and (nxt is None or nxt.strip()[:1] in (b"}", b")", b"]")):
        start = prev_start
    elif prev.rstrip().endswith(openers) and nxt is not None and is_blank(nxt):
        end = min(next_end + 1, len(source))
    cut[0], cut[1] = start, end


def strip(language: str, source: bytes, comments: list[Comment]) -> bytes:
    cuts = []
    for c in comments:
        line_start, line_end = line_bounds(source, c.start, c.end)
        before, after = source[line_start : c.start], source[c.end : line_end]
        if is_blank(before) and is_blank(after):
            cuts.append([line_start, min(line_end + 1, len(source)), True, b""])
        elif is_blank(after):
            cuts.append([line_start + len(before.rstrip()), line_end, False, b""])
        else:
            end = c.end + len(after) - len(after.lstrip(b" \t"))
            word = re.compile(rb"\w")
            joins_words = bool(word.match(before[-1:]) and word.match(after[:1]))
            cuts.append([c.start, end, False, b" " if joins_words else b""])

    merged: list[list] = []
    for cut in cuts:
        if merged and cut[2] and merged[-1][2] and merged[-1][1] == cut[0]:
            merged[-1][1] = cut[1]
        else:
            merged.append(cut)

    for i, cut in enumerate(merged):
        if cut[2]:
            widen(language, source, cut)
            if i and cut[0] < merged[i - 1][1]:
                cut[0] = merged[i - 1][1]

    out = bytearray(source)
    for start, end, _, replacement in reversed(merged):
        out[start:end] = replacement
    return bytes(out)


def git(*args: str) -> str:
    return subprocess.run(["git", *args], cwd=ROOT, check=True, capture_output=True, text=True).stdout


def in_revision(rev: str, path: str) -> bool:
    return subprocess.run(["git", "cat-file", "-e", f"{rev}:{path}"], cwd=ROOT, capture_output=True).returncode == 0


def read(path: str, rev: str | None) -> bytes:
    if rev:
        return subprocess.run(["git", "show", f"{rev}:{path}"], cwd=ROOT, check=True, capture_output=True).stdout
    return (ROOT / path).read_bytes()


def changed_paths(base: str, head: str | None) -> list[str]:
    paths = git(
        "-c", "core.quotePath=false", "diff", "--name-only", "--no-renames", "--diff-filter=AM",
        base, *([head] if head else []),
    ).splitlines()
    if not head:
        paths += git("-c", "core.quotePath=false", "ls-files", "--others", "--exclude-standard").splitlines()
    return sorted(set(p for p in paths if p))


def selected(paths: list[str], filters: list[str]) -> list[str]:
    if not filters:
        return paths
    prefixes = [str(Path(f).resolve().relative_to(ROOT)) for f in filters]
    return [p for p in paths if any(p == f or p.startswith(f.rstrip("/") + "/") for f in prefixes)]


def new_comments(base: str | None, head: str | None, path: str) -> tuple[str, bytes, list[Comment]] | None:
    if path.startswith(SKIPPED_DIRS):
        return None
    language = language_for(path)
    if language is None:
        if Path(path).suffix:
            return None
        source = read(path, head)
        language = language_for(path, source)
        if language is None:
            return None
    else:
        source = read(path, head)
    if is_generated(source):
        return None
    comments = find_comments(language, source)
    if base is not None and in_revision(base, path):
        existing = Counter(c.text for c in find_comments(language, read(path, base)))
        added = []
        for comment in comments:
            if existing[comment.text] > 0:
                existing[comment.text] -= 1
            else:
                added.append(comment)
        comments = added
    return language, source, comments


def report(path: str, comments: list[Comment]) -> list[str]:
    return [f"{path}:{c.line}: {c.text.splitlines()[0][:100]}" for c in comments]


def cmd_check(args) -> int:
    findings = []
    for path in selected(changed_paths(args.base, args.head), args.paths):
        result = new_comments(args.base, args.head, path)
        if result and result[2]:
            findings += report(path, result[2])
    if findings:
        print("\n".join(findings))
        print(
            f"\n{len(findings)} code comment(s) added since {args.base}; inline code comments are forbidden (ADR-0005)."
            f"\nRemove them with: scripts/strip-comments.py fix {args.base}",
            file=sys.stderr,
        )
        return 1
    return 0


def cmd_fix(args) -> int:
    if args.all:
        paths = [
            p for p in git("-c", "core.quotePath=false", "ls-files").splitlines()
            if p and not p.startswith(SWEEP_EXCLUDED)
        ]
        base, args.paths = None, ([args.base] if args.base else []) + args.paths
    else:
        if not args.base:
            sys.exit("fix needs BASE or --all")
        paths, base = changed_paths(args.base, None), args.base
    changed, failed = [], []
    for path in selected(paths, args.paths):
        if not (ROOT / path).is_file():
            continue
        result = new_comments(base, None, path)
        if not result or not result[2]:
            continue
        language, source, comments = result
        stripped = strip(language, source, comments)
        if parse_errors(language, stripped) > parse_errors(language, source):
            failed.append(path)
            continue
        (ROOT / path).write_bytes(stripped)
        changed.append(path)
    rs_files = [str(ROOT / p) for p in changed if p.endswith(".rs")]
    if rs_files and shutil.which("rustfmt"):
        subprocess.run(["rustfmt", *rs_files], check=True)
    for path in changed:
        print(f"stripped {path}")
    for path in failed:
        print(f"skipped {path}: stripping would break parsing; remove its comments by hand", file=sys.stderr)
    return 1 if failed else 0


def cmd_strip(args) -> int:
    source = Path(args.file).read_bytes()
    language = language_for(args.file, source)
    if language is None:
        sys.exit(f"unsupported file type: {args.file}")
    sys.stdout.buffer.write(strip(language, source, find_comments(language, source)))
    return 0


def cmd_hook(_args) -> int:
    event = json.load(sys.stdin)
    file_path = event.get("tool_input", {}).get("file_path")
    if not file_path:
        return 0
    try:
        path = str(Path(file_path).resolve().relative_to(ROOT))
    except ValueError:
        return 0
    if not (ROOT / path).is_file():
        return 0
    has_head = subprocess.run(
        ["git", "rev-parse", "-q", "--verify", "HEAD"], cwd=ROOT, capture_output=True
    ).returncode == 0
    base = "HEAD" if has_head else None
    result = new_comments(base, None, path)
    if not result or not result[2]:
        return 0
    print(
        "Inline code comments are not allowed in this repository (ADR-0005). Remove these:\n"
        + "\n".join(report(path, result[2])),
        file=sys.stderr,
    )
    return 2


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Finds and removes inline code comments while preserving Rust /// doc comments, "
        "Python docstrings, and tool directives (shebangs, SAFETY, PEP 723, shellcheck, eslint).",
    )
    sub = parser.add_subparsers(dest="command", required=True)

    check = sub.add_parser("check", help="list comments added since BASE; exit 1 if any")
    check.add_argument("base")
    check.add_argument("--head", help="check this revision instead of the working tree")
    check.add_argument("paths", nargs="*")
    check.set_defaults(func=cmd_check)

    fix = sub.add_parser(
        "fix", help="remove comments added since BASE in the working tree, or every comment with --all"
    )
    fix.add_argument("base", nargs="?")
    fix.add_argument("--all", action="store_true", help=f"every tracked file except {', '.join(SWEEP_EXCLUDED)}")
    fix.add_argument("paths", nargs="*")
    fix.set_defaults(func=cmd_fix)

    strip_one = sub.add_parser("strip", help="print FILE with every forbidden comment removed")
    strip_one.add_argument("file")
    strip_one.set_defaults(func=cmd_strip)

    hook = sub.add_parser("hook", help="editor hook: exit 2 when an edit adds forbidden comments")
    hook.set_defaults(func=cmd_hook)

    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
