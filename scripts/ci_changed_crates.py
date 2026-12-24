#!/usr/bin/env python3
"""Map changed paths to affected workspace crates for pull request CI.

Usage:
  ci_changed_crates.py --event EVENT [--repo ROOT] [--files FILE|-] [PATH ...]

Changed paths are read from positional PATH arguments when present, otherwise
from --files FILE (`-` reads stdin), otherwise from stdin, one path per line.
The script prints key=value lines suitable for appending to $GITHUB_OUTPUT:

  full=true|false
  crates=<space-separated package names>
  crate_args=-p <name> ... (empty when full=true)

Only the Python standard library is used; cargo is never invoked.

Mapping:
- A path under `crates/<member>/...` maps to that workspace member's package.
- `Cargo.toml`, `Cargo.lock`, `.cargo/**`, `rust-toolchain.toml`,
  `.config/**`, `third_party/**`, and the `tests/test262` submodule trigger the
  full workspace checks.
- Any other `*.rs` file, Cargo manifest, or path under `crates/` that does not
  belong to a workspace member triggers the full workspace checks.
- Unrelated files (documentation, scripts, other test assets) are ignored.

Dependency closure:
- Every workspace crate's `Cargo.toml` is parsed for `[dependencies]`,
  `[dev-dependencies]`, `[build-dependencies]`, and the matching target-specific
  tables. Path dependencies, workspace-inherited dependencies from the root
  `[workspace.dependencies]`, and dependencies named after a workspace package
  are resolved to workspace crates. Affected crates are the directly changed
  crates plus every transitive dependent (reverse closure).

Full fallback:
- Any event other than `pull_request` (push to main, workflow_dispatch).
- Root workspace, toolchain, vendor, test262, or crate-mapping escapes above.
- No affected crate remains after filtering unrelated files.
- `oxide_vm` is affected. It is the only crate split into five test shards, so
  running it in one affected job would become the long pole.
- More than MAX_AFFECTED_CRATES crates are affected. The full matrix spreads
  non-vm crates across three parallel packs, while the affected job runs its
  whole `-p` set in one job, so fall back once the set approaches a pack.
"""

from __future__ import annotations

import argparse
import re
import sys
import tomllib
from pathlib import Path
from typing import Any

MAX_AFFECTED_CRATES = 8
OXIDE_VM_CRATE = "oxide_vm"
CRATE_NAME_RE = re.compile(r"^[a-z0-9_-]+$")

ROOT_FULL_PATHS = {
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "rust-toolchain",
    "tests/test262",
}
ROOT_FULL_PREFIXES = (
    ".cargo/",
    ".config/",
    "third_party/",
    "tests/test262/",
)
DEP_SECTIONS = (
    "dependencies",
    "dev-dependencies",
    "build-dependencies",
)


class WorkspaceError(Exception):
    """Raised when workspace manifests cannot be resolved safely."""


def normalize_path(raw: str) -> str | None:
    path = raw.strip().replace("\\", "/")
    while path.startswith("./"):
        path = path[2:]
    if not path:
        return None
    if path.startswith("/") or ".." in path.split("/"):
        raise WorkspaceError(f"unexpected changed path: {raw!r}")
    return path


def is_full_path(path: str) -> bool:
    return path in ROOT_FULL_PATHS or path.startswith(ROOT_FULL_PREFIXES)


def expand_members(repo: Path, members: Any) -> list[Path]:
    if not isinstance(members, list) or not members:
        raise WorkspaceError("workspace.members is missing or empty")
    dirs: list[Path] = []
    for entry in members:
        if not isinstance(entry, str) or not entry:
            raise WorkspaceError(f"invalid workspace member: {entry!r}")
        if any(ch in entry for ch in "*?["):
            matches = sorted(p for p in repo.glob(entry) if p.is_dir())
            if not matches:
                raise WorkspaceError(f"workspace member glob matched nothing: {entry}")
            dirs.extend(matches)
        else:
            dirs.append(repo / entry)
    return dirs


def load_toml(path: Path) -> dict[str, Any]:
    try:
        with path.open("rb") as handle:
            return tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise WorkspaceError(f"cannot parse {path}: {exc}") from exc


def resolve_dep_crate(
    dep_key: str,
    dep_value: Any,
    crate_dir: Path,
    repo: Path,
    dir_to_name: dict[Path, str],
    name_to_dir: dict[str, Path],
    workspace_deps: dict[str, Any],
) -> str | None:
    package_override = None
    path_value = None
    use_workspace = False

    if isinstance(dep_value, dict):
        if isinstance(dep_value.get("package"), str):
            package_override = dep_value["package"]
        if isinstance(dep_value.get("path"), str):
            path_value = dep_value["path"]
        use_workspace = dep_value.get("workspace") is True

    if path_value:
        resolved = (crate_dir / path_value).resolve()
        if resolved in dir_to_name:
            return dir_to_name[resolved]
        if package_override is None:
            package_override = Path(path_value).name

    if use_workspace:
        ws_entry = workspace_deps.get(dep_key)
        if isinstance(ws_entry, dict):
            if package_override is None and isinstance(ws_entry.get("package"), str):
                package_override = ws_entry["package"]
            ws_path = ws_entry.get("path")
            if isinstance(ws_path, str):
                resolved = (repo / ws_path).resolve()
                if resolved in dir_to_name:
                    return dir_to_name[resolved]
                if package_override is None:
                    package_override = Path(ws_path).name

    candidate = package_override or dep_key
    if candidate in name_to_dir:
        return candidate
    return None


def collect_dependency_tables(manifest: dict[str, Any]) -> list[dict[str, Any]]:
    tables: list[dict[str, Any]] = []
    for section in DEP_SECTIONS:
        table = manifest.get(section)
        if isinstance(table, dict):
            tables.append(table)
    target = manifest.get("target")
    if isinstance(target, dict):
        for cfg in target.values():
            if not isinstance(cfg, dict):
                continue
            for section in DEP_SECTIONS:
                table = cfg.get(section)
                if isinstance(table, dict):
                    tables.append(table)
    return tables


def load_workspace(repo: Path) -> tuple[dict[Path, str], dict[str, set[str]]]:
    root_manifest = load_toml(repo / "Cargo.toml")
    workspace = root_manifest.get("workspace")
    if not isinstance(workspace, dict):
        raise WorkspaceError("root Cargo.toml has no [workspace] table")

    members = expand_members(repo, workspace.get("members"))
    workspace_deps = workspace.get("dependencies", {})
    if not isinstance(workspace_deps, dict):
        raise WorkspaceError("workspace.dependencies must be a table")

    dir_to_name: dict[Path, str] = {}
    name_to_dir: dict[str, Path] = {}
    manifests: dict[str, tuple[Path, dict[str, Any]]] = {}

    for crate_dir in members:
        resolved_dir = crate_dir.resolve()
        manifest_path = resolved_dir / "Cargo.toml"
        manifest = load_toml(manifest_path)
        package = manifest.get("package")
        if not isinstance(package, dict) or not isinstance(package.get("name"), str):
            raise WorkspaceError(f"{manifest_path} has no package.name")
        name = package["name"]
        if not CRATE_NAME_RE.fullmatch(name):
            raise WorkspaceError(f"unsafe crate name in {manifest_path}: {name!r}")
        if name in name_to_dir:
            raise WorkspaceError(f"duplicate workspace package name: {name}")
        dir_to_name[resolved_dir] = name
        name_to_dir[name] = resolved_dir
        manifests[name] = (resolved_dir, manifest)

    # Reverse dependency edges: dependency -> dependent.
    dependents: dict[str, set[str]] = {name: set() for name in manifests}
    for name, (crate_dir, manifest) in manifests.items():
        for table in collect_dependency_tables(manifest):
            for dep_key, dep_value in table.items():
                dep_name = resolve_dep_crate(
                    dep_key,
                    dep_value,
                    crate_dir,
                    repo.resolve(),
                    dir_to_name,
                    name_to_dir,
                    workspace_deps,
                )
                if dep_name is not None and dep_name != name:
                    dependents.setdefault(dep_name, set()).add(name)

    return dir_to_name, dependents


def reverse_closure(direct: set[str], dependents: dict[str, set[str]]) -> set[str]:
    affected = set(direct)
    stack = list(direct)
    while stack:
        crate = stack.pop()
        for dependent in dependents.get(crate, set()):
            if dependent not in affected:
                affected.add(dependent)
                stack.append(dependent)
    return affected


def map_changed_paths(
    paths: list[str], repo: Path, dir_to_name: dict[Path, str]
) -> tuple[set[str], str | None]:
    member_dirs: dict[str, str] = {}
    for abs_dir, name in dir_to_name.items():
        rel = abs_dir.relative_to(repo.resolve()).as_posix()
        member_dirs[rel] = name

    direct: set[str] = set()
    for raw in paths:
        try:
            path = normalize_path(raw)
        except WorkspaceError as exc:
            return set(), str(exc)
        if path is None:
            continue
        if is_full_path(path):
            return set(), f"workspace-level path changed: {path}"
        if path.startswith("crates/"):
            parts = path.split("/")
            if len(parts) >= 2:
                member = "crates/" + parts[1]
                if member in member_dirs:
                    direct.add(member_dirs[member])
                    continue
            return set(), f"path under crates/ is not a workspace member: {path}"
        if path.endswith(".rs"):
            return set(), f"unmapped Rust source file: {path}"
        if Path(path).name in ("Cargo.toml", "Cargo.lock"):
            return set(), f"unmapped Cargo manifest: {path}"
        if Path(path).name.startswith("rust-toolchain"):
            return set(), f"unmapped toolchain file: {path}"
    if not direct:
        return set(), "no affected crate mapped from changed paths"
    return direct, None


def read_paths(args: argparse.Namespace) -> list[str]:
    if args.paths:
        return list(args.paths)
    if args.files:
        if args.files == "-":
            text = sys.stdin.read()
        else:
            text = Path(args.files).read_text(encoding="utf-8")
    else:
        text = sys.stdin.read()
    return text.splitlines()


def emit(full: bool, crates: set[str], reason: str) -> None:
    if full:
        print(f"ci_changed_crates: full ({reason})", file=sys.stderr)
        print("full=true")
        print("crates=")
        print("crate_args=")
        return
    ordered = sorted(crates)
    for name in ordered:
        if not CRATE_NAME_RE.fullmatch(name):
            print(f"ci_changed_crates: unsafe crate name {name!r}", file=sys.stderr)
            print("full=true")
            print("crates=")
            print("crate_args=")
            return
    args = " ".join(f"-p {name}" for name in ordered)
    print(f"ci_changed_crates: affected {' '.join(ordered)}", file=sys.stderr)
    print("full=false")
    print(f"crates={' '.join(ordered)}")
    print(f"crate_args={args}")


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Map changed paths to affected workspace crates for CI."
    )
    parser.add_argument(
        "--event",
        required=True,
        help="GitHub event name; only pull_request uses affected scope",
    )
    parser.add_argument(
        "--repo",
        default=".",
        help="repository root (default: current directory)",
    )
    parser.add_argument(
        "--files",
        metavar="FILE",
        help="read newline-separated paths from FILE ('-' for stdin)",
    )
    parser.add_argument(
        "paths",
        nargs="*",
        help="changed paths; when present they override --files/stdin",
    )
    args = parser.parse_args()

    repo = Path(args.repo).resolve()

    if args.event != "pull_request":
        emit(True, set(), f"event {args.event} always runs full checks")
        return 0

    try:
        paths = read_paths(args)
    except OSError as exc:
        print(f"ci_changed_crates: cannot read changed paths: {exc}", file=sys.stderr)
        emit(True, set(), "changed path input unreadable")
        return 0

    if not paths:
        emit(True, set(), "empty changed path list")
        return 0

    try:
        dir_to_name, dependents = load_workspace(repo)
        direct, map_reason = map_changed_paths(paths, repo, dir_to_name)
    except WorkspaceError as exc:
        print(f"ci_changed_crates: {exc}", file=sys.stderr)
        emit(True, set(), "workspace resolution failed")
        return 0

    if map_reason is not None:
        emit(True, set(), map_reason)
        return 0

    affected = reverse_closure(direct, dependents)

    if OXIDE_VM_CRATE in affected:
        emit(True, set(), f"{OXIDE_VM_CRATE} is affected and owns five test shards")
        return 0
    if len(affected) > MAX_AFFECTED_CRATES:
        emit(
            True,
            set(),
            f"{len(affected)} affected crates exceed limit {MAX_AFFECTED_CRATES}",
        )
        return 0

    emit(False, affected, "")
    return 0


if __name__ == "__main__":
    sys.exit(main())
