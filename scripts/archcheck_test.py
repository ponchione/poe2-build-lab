#!/usr/bin/env -S uv run --quiet --script
# /// script
# requires-python = ">=3.12"
# dependencies = ["pyyaml==6.0.2"]
# ///
import subprocess
import sys
import tempfile
from pathlib import Path

import yaml

REPO_ROOT = Path(__file__).resolve().parent.parent
ARCHCHECK = REPO_ROOT / "scripts/archcheck.py"
ADR_0007 = REPO_ROOT / "docs/adr/0007-prefer-deletion-and-root-cause-fixes.md"


def run_git(cwd: Path, *args: str) -> None:
    subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True, text=True)


def run_archcheck(repo: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [str(ARCHCHECK), "--root", str(repo), *args],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
    )


def write_file(path: Path, content: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def init_fixture_repo(repo: Path) -> None:
    run_git(repo, "init")
    run_git(repo, "config", "user.email", "test@example.com")
    run_git(repo, "config", "user.name", "Test")

    write_file(repo / "Makefile", "all:\n\t@true\n")
    write_file(repo / "Cargo.toml", "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n")
    write_file(repo / "scripts/archcheck.py", "")
    write_file(repo / "scripts/local-checks.sh", "")
    write_file(
        repo / "docs/adr/0007-prefer-deletion-and-root-cause-fixes.md",
        ADR_0007.read_text(encoding="utf-8"),
    )
    write_file(repo / "lua/init.lua", "return {}\n")

    write_file(
        repo / "docs/architecture/primitives.yaml",
        """version: 1
primitives:
  - id: factory-gates
    layer: L0
    summary: Gates.
    reversibility: two_way_door
    paths:
      - "Makefile"
      - "docs/**"
      - "lua/**"
      - "scripts/**"
      - "src/**"
      - "web/**"
    entrypoint: "Makefile"
    depends_on: []
    invariants:
      - "Ratchets only tighten."
    adrs: ["ADR-0007"]
""",
    )
    write_file(
        repo / "docs/architecture/ratchets.yaml",
        """version: 1
max_lines: 10
allow_attributes: 1
file_lines:
  src/config/big.rs: 14
legacy_layer_edges: []
""",
    )
    write_file(repo / "src/lib.rs", "pub mod config;\npub mod ui;\n")
    write_file(repo / "src/main.rs", "fn main() {}\n")
    write_file(repo / "src/config/mod.rs", "pub mod big;\n")
    big_lines = ["#[allow(clippy::too_many_arguments)]"] + [f"pub fn f{i}() {{}}" for i in range(13)]
    write_file(repo / "src/config/big.rs", "\n".join(big_lines) + "\n")
    write_file(repo / "src/ui/mod.rs", "pub mod server;\n")
    write_file(
        repo / "src/ui/server.rs",
        'pub fn routes() {\n    let _ = r#".route("/health", get) .route("/items/{id}", get) .route("/items/{id}/view", get)"#;\n}\n',
    )
    write_file(repo / "web/app.js", "import { fetchItems } from './api.js';\nexport { fetchItems };\n")
    write_file(
        repo / "web/api.js",
        "export function fetchItems(id) {\n  requestJson('/api/health');\n  requestJson(`/api/items/${encodeURIComponent(id)}/view${buildQuery({ a: 1 })}`);\n  return requestJson(`/api/items/${encodeURIComponent(id)}`);\n}\n",
    )

    run_git(repo, "add", ".")
    run_git(repo, "commit", "-m", "baseline")


def assert_fails_with(proc: subprocess.CompletedProcess[str], needle: str, label: str) -> None:
    combined = proc.stdout + "\n" + proc.stderr
    assert proc.returncode != 0, f"{label}: expected failure, got exit 0:\n{combined}"
    assert needle in combined, f"{label}: expected {needle!r} in output:\n{combined}"


def assert_passes(proc: subprocess.CompletedProcess[str], label: str) -> None:
    combined = proc.stdout + "\n" + proc.stderr
    assert proc.returncode == 0, f"{label}: expected pass, got exit {proc.returncode}:\n{combined}"


def test_adr0007_enforcement() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp)
        init_fixture_repo(repo)
        ratchets_path = repo / "docs/architecture/ratchets.yaml"
        baseline_ratchets = ratchets_path.read_text(encoding="utf-8")

        assert_passes(run_archcheck(repo, "--base", "HEAD"), "clean baseline")

        write_file(
            ratchets_path,
            """version: 1
max_lines: 12
allow_attributes: 2
file_lines:
  src/config/big.rs: 16
  src/config/mod.rs: 11
legacy_layer_edges:
  - src/config/mod.rs -> ui
""",
        )
        proc = run_archcheck(repo, "--base", "HEAD")
        assert_fails_with(proc, "max_lines raised", "raise max_lines")
        assert_fails_with(proc, "allow_attributes raised", "raise allow_attributes")
        assert_fails_with(proc, "file_lines['src/config/big.rs'] raised", "raise file_lines")
        assert_fails_with(proc, "cannot add new oversized-file exemption", "add new file_lines")
        assert_fails_with(proc, "cannot add new legacy_layer_edges", "add legacy_layer_edges")
        write_file(ratchets_path, baseline_ratchets)

        shrunk_lines = ["#[allow(clippy::too_many_arguments)]"] + [f"pub fn f{i}() {{}}" for i in range(11)]
        write_file(repo / "src/config/big.rs", "\n".join(shrunk_lines) + "\n")
        assert_fails_with(run_archcheck(repo, "--base", "HEAD"), "lock it in with 'make tighten-ratchets'", "slack file_lines")
        assert_passes(run_archcheck(repo, "--tighten"), "tighten partial shrink")
        assert yaml.safe_load(ratchets_path.read_text(encoding="utf-8"))["file_lines"]["src/config/big.rs"] == 12
        assert_passes(run_archcheck(repo, "--base", "HEAD"), "passes after tighten")

        graduated_lines = [f"pub fn f{i}() {{}}" for i in range(8)]
        write_file(repo / "src/config/big.rs", "\n".join(graduated_lines) + "\n")
        proc = run_archcheck(repo, "--base", "HEAD")
        assert_fails_with(proc, "remove it with 'make tighten-ratchets'", "graduate file_lines")
        assert_fails_with(proc, "allow_attributes shrank", "slack allow_attributes")
        assert_passes(run_archcheck(repo, "--tighten"), "tighten graduate + allow")
        tight = yaml.safe_load(ratchets_path.read_text(encoding="utf-8"))
        assert tight["file_lines"] == {}
        assert tight["allow_attributes"] == 0
        assert_passes(run_archcheck(repo, "--base", "HEAD"), "passes after graduation")

        run_git(repo, "checkout", "--", ".")

        write_file(
            repo / "src/config/mod.rs",
            'pub mod big;\n#[allow(dead_code)]\n#[deprecated]\n#[serde(alias = "old")]\npub fn legacy_wrapper() {}\n',
        )
        proc = run_archcheck(repo, "--base", "HEAD")
        assert_fails_with(proc, "Do not add #[allow(...)] suppressions", "forbid allow")
        assert_fails_with(proc, "Do not deprecate internal code", "forbid deprecated")
        assert_fails_with(proc, "Do not add #[serde(alias = ...)]", "forbid serde alias")
        assert_fails_with(proc, "Do not introduce backwards-compatibility shims", "forbid legacy_wrapper")
        run_git(repo, "checkout", "--", "src/config/mod.rs")

        write_file(
            repo / "src/ui/server.rs",
            'pub fn routes() {\n    let _ = r#".route("/health", get) .route("/items/{id}", get) .route("/items/{id}/view", get) .route("/legacy", get)"#;\n}\n',
        )
        assert_fails_with(run_archcheck(repo, "--base", "HEAD"), "orphan route '/api/legacy'", "orphan server route")
        run_git(repo, "checkout", "--", "src/ui/server.rs")

        write_file(repo / "src/config/orphan.rs", "pub fn unused() {}\n")
        write_file(repo / "web/orphan.js", "export const x = 1;\n")
        proc = run_archcheck(repo, "--base", "HEAD")
        assert_fails_with(proc, "dead Rust module", "dead Rust module")
        assert_fails_with(proc, "dead web module", "dead web module")


def main() -> int:
    test_adr0007_enforcement()
    print("archcheck_test passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
