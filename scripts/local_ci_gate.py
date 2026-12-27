#!/usr/bin/env python3
"""Run the local equivalents of OxideJS CI checks.

Usage:
  python3 scripts/local_ci_gate.py --base <rev>
  python3 scripts/local_ci_gate.py --full

Changed mode diffs <rev>...HEAD, derives the affected crates with
scripts/ci_changed_crates.py, and runs only the CI steps that apply. Full mode
runs the workspace build, clippy, and test matrix like a push to main.
Fast checks always run; all cargo checks use --locked.
"""

from __future__ import annotations

import argparse
import os
import shlex
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PY = sys.executable


def log(message: str) -> None:
    print(message, flush=True)


def run(cmd: list[str], *, capture: bool = False) -> subprocess.CompletedProcess[str]:
    log(f"$ {shlex.join(cmd)}")
    if capture:
        return subprocess.run(
            cmd,
            cwd=ROOT,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
    return subprocess.run(cmd, cwd=ROOT, text=True)


def fail(cmd: list[str] | str, code: int) -> int:
    if isinstance(cmd, list):
        cmd = shlex.join(cmd)
    print(f"local_ci_gate: failed (exit {code}): {cmd}", file=sys.stderr)
    return 1


def check_git_clean() -> str | None:
    proc = run(
        ["git", "status", "--porcelain", "--untracked-files=normal"],
        capture=True,
    )
    if proc.returncode != 0:
        return f"cannot inspect working tree: {proc.stderr.strip()}"
    dirty = proc.stdout.strip()
    if dirty:
        return "working tree is dirty; commit changes before running the local CI gate:\n" + dirty
    return None


def resolve_base(raw: str | None) -> str:
    base = raw or os.environ.get("W1MER_BASE") or ""
    if not base:
        base = "origin/main"
    proc = run(["git", "rev-parse", "--verify", f"{base}^{{commit}}"], capture=True)
    if proc.returncode != 0:
        raise SystemExit(f"local_ci_gate: base revision not found: {base}")
    return base


def changed_paths(base: str) -> list[str]:
    proc = run(["git", "diff", "--name-only", f"{base}...HEAD"], capture=True)
    if proc.returncode != 0:
        raise SystemExit(f"local_ci_gate: git diff failed: {proc.stderr.strip()}")
    return [line for line in proc.stdout.splitlines() if line]


def is_rust_path(path: str) -> bool:
    return (
        path.endswith(".rs")
        or path in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "rust-toolchain")
        or path.endswith("/Cargo.toml")
        or path.startswith((".cargo/", ".config/", "third_party/", "crates/", "tests/"))
    )


def is_fmt_path(path: str) -> bool:
    return path.endswith(".rs") or path == "rustfmt.toml"


def is_dep_path(path: str) -> bool:
    return (
        path in ("Cargo.toml", "Cargo.lock", "deny.toml")
        or path.endswith("/Cargo.toml")
        or path.startswith((".cargo/", "third_party/"))
    )


def run_script(script: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return run([PY, str(script.relative_to(ROOT)), *args], capture=True)


def run_fast_checks() -> int:
    docs = run_script(ROOT / "scripts" / "check_public_docs.py")
    if docs.returncode != 0:
        sys.stdout.write(docs.stdout)
        sys.stderr.write(docs.stderr)
        return fail("scripts/check_public_docs.py", docs.returncode)
    if not docs.stdout.startswith("check_public_docs: ok"):
        sys.stdout.write(docs.stdout)

    meta = run_script(ROOT / "scripts" / "gen_ci_test_jobs.py", "--validate")
    if meta.returncode != 0:
        sys.stdout.write(meta.stdout)
        sys.stderr.write(meta.stderr)
        return fail("scripts/gen_ci_test_jobs.py --validate", meta.returncode)
    log(meta.stdout.strip())

    deny = run_script(ROOT / "scripts" / "check_deny_policy.py")
    if deny.returncode != 0:
        sys.stdout.write(deny.stdout)
        sys.stderr.write(deny.stderr)
        return fail("scripts/check_deny_policy.py", deny.returncode)
    log(deny.stdout.strip())

    codebase = ROOT / ".w1mer" / "codebase"
    if (codebase / "STACK.md").is_file():
        check_docs = run(["bash", "scripts/check_docs.sh"], capture=True)
        if check_docs.returncode != 0:
            sys.stdout.write(check_docs.stdout)
            sys.stderr.write(check_docs.stderr)
            return fail("bash scripts/check_docs.sh", check_docs.returncode)
        log("check_docs: ok")
    return 0


def run_locked_metadata() -> int:
    offline = run(
        ["cargo", "metadata", "--locked", "--offline", "--format-version", "1"],
        capture=True,
    )
    if offline.returncode == 0:
        log("$ cargo metadata --locked --offline --format-version 1")
        return 0
    online = run(["cargo", "metadata", "--locked", "--format-version", "1"])
    if online.returncode != 0:
        return fail("cargo metadata --locked --format-version 1", online.returncode)
    return 0


def affected_command_args(paths: list[str]) -> tuple[bool, list[str]]:
    proc = subprocess.run(
        [PY, "scripts/ci_changed_crates.py", "--event", "pull_request", "--repo", ".", "--files", "-"],
        cwd=ROOT,
        input="\n".join(paths) + "\n",
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if proc.returncode != 0:
        print(proc.stderr, file=sys.stderr)
        raise SystemExit("local_ci_gate: ci_changed_crates.py failed")
    values: dict[str, str] = {}
    for line in proc.stdout.splitlines():
        if "=" in line:
            key, value = line.split("=", 1)
            values[key] = value
    full = values.get("full") == "true"
    crate_args = values.get("crate_args", "").split()
    if not full and not crate_args:
        full = True
    return full, crate_args


def run_cargo_checks(full: bool, changed: list[str]) -> int:
    if not full and not any(is_rust_path(path) for path in changed):
        log("local_ci_gate: no Rust changes; skipping cargo build, clippy, and tests")
        return 0

    workspace = full
    crate_args: list[str] = []
    if not workspace:
        workspace, crate_args = affected_command_args(changed)

    if full or any(is_fmt_path(path) for path in changed):
        proc = run(["cargo", "fmt", "--all", "--", "--check"])
        if proc.returncode != 0:
            return fail("cargo fmt --all -- --check", proc.returncode)

    if full or any(is_dep_path(path) for path in changed):
        rc = run_locked_metadata()
        if rc:
            return rc

    scope_args = ["--workspace"] if workspace else crate_args
    log(f"local_ci_gate: cargo scope = {'full workspace' if workspace else ' '.join(crate_args)}")

    build = run(["cargo", "build", "--locked", *scope_args])
    if build.returncode != 0:
        return fail("cargo build", build.returncode)

    clippy = run(["cargo", "clippy", "--locked", *scope_args, "--all-targets", "--", "-D", "warnings"])
    if clippy.returncode != 0:
        return fail("cargo clippy", clippy.returncode)

    nextest = run(
        [
            "cargo",
            "nextest",
            "run",
            "--locked",
            "--profile",
            "ci",
            "--failure-output",
            "immediate-final",
            "--status-level",
            "fail",
            *scope_args,
        ]
    )
    if nextest.returncode != 0:
        return fail("cargo nextest run", nextest.returncode)
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Run local counterparts of OxideJS CI checks.")
    parser.add_argument("--base", help="base revision for changed mode (default: W1MER_BASE or origin/main)")
    parser.add_argument("--full", action="store_true", help="run full workspace cargo checks")
    parser.add_argument("--allow-dirty", action="store_true", help="skip the clean working tree check")
    args = parser.parse_args()

    if not args.allow_dirty:
        dirty = check_git_clean()
        if dirty:
            print(f"local_ci_gate: {dirty}", file=sys.stderr)
            return 1

    rc = run_fast_checks()
    if rc:
        return rc

    changed: list[str] = []
    if not args.full:
        base = resolve_base(args.base)
        changed = changed_paths(base)
        log(f"local_ci_gate: changed files since {base}: {len(changed)}")
        for path in changed:
            log(f"  {path}")

    return run_cargo_checks(args.full, changed)


if __name__ == "__main__":
    sys.exit(main())
