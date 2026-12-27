#!/usr/bin/env python3
"""Check workspace crates against the cargo-deny license policy.

Usage: python3 scripts/check_deny_policy.py

Read-only; no cargo invocation or network access. Every workspace crate must
either declare an SPDX license expression or have a matching
`[[licenses.clarify]]` entry in deny.toml whose license-file path exists.
"""

from __future__ import annotations

import sys
from pathlib import Path

from oxide_repo import RepoError, load_toml, workspace_members

ROOT = Path(__file__).resolve().parents[1]


def inherited(package: dict, workspace_package: dict, key: str):
    value = package.get(key)
    if isinstance(value, dict) and value.get("workspace") is True:
        return workspace_package.get(key)
    return value


def main() -> int:
    try:
        root_manifest = load_toml(ROOT / "Cargo.toml")
        workspace = root_manifest.get("workspace")
        if not isinstance(workspace, dict):
            raise RepoError("root Cargo.toml has no [workspace] table")
        workspace_package = workspace.get("package", {})
        if not isinstance(workspace_package, dict):
            workspace_package = {}
        deny = load_toml(ROOT / "deny.toml")
        members = workspace_members(ROOT)
    except RepoError as exc:
        print(f"check_deny_policy: {exc}", file=sys.stderr)
        return 2

    licenses = deny.get("licenses", {})
    clarify_entries = licenses.get("clarify", []) if isinstance(licenses, dict) else []
    if not isinstance(clarify_entries, list):
        print("check_deny_policy: deny.toml licenses.clarify must be a list", file=sys.stderr)
        return 2

    errors: list[str] = []
    clarify: dict[str, dict] = {}
    for entry in clarify_entries:
        if not isinstance(entry, dict):
            errors.append("deny.toml: licenses.clarify entry must be a table")
            continue
        crate = entry.get("crate")
        if not isinstance(crate, str) or not crate:
            errors.append("deny.toml: licenses.clarify entry missing crate name")
            continue
        if crate in clarify:
            errors.append(f"deny.toml: duplicate clarify entry for {crate}")
            continue
        clarify[crate] = entry

    crates: dict[str, tuple[Path, dict]] = {}
    for crate_dir in members:
        manifest_path = crate_dir / "Cargo.toml"
        try:
            manifest = load_toml(manifest_path)
        except RepoError as exc:
            errors.append(str(exc))
            continue
        package = manifest.get("package")
        if not isinstance(package, dict) or not isinstance(package.get("name"), str):
            errors.append(f"{manifest_path}: missing package.name")
            continue
        name = package["name"]
        if name in crates:
            errors.append(f"{manifest_path}: duplicate workspace package name {name}")
            continue
        crates[name] = (crate_dir, package)

    for name, (crate_dir, package) in sorted(crates.items()):
        license_expr = inherited(package, workspace_package, "license")
        if isinstance(license_expr, str) and license_expr.strip():
            continue
        entry = clarify.get(name)
        if entry is None:
            errors.append(
                f"{name}: missing [[licenses.clarify]] entry for a crate without an "
                "SPDX license expression"
            )
            continue
        expression = entry.get("expression")
        if not isinstance(expression, str) or not expression.strip():
            errors.append(f"{name}: clarify entry has no expression")
        license_files = entry.get("license-files")
        if not isinstance(license_files, list) or not license_files:
            errors.append(f"{name}: clarify entry has no license-files")
            continue
        for item in license_files:
            if not isinstance(item, dict) or not isinstance(item.get("path"), str):
                errors.append(f"{name}: clarify license-files entry missing path")
                continue
            path = (crate_dir / item["path"]).resolve()
            try:
                path.relative_to(ROOT)
            except ValueError:
                errors.append(f"{name}: clarify license path escapes the repository: {item['path']}")
                continue
            if not path.is_file():
                errors.append(f"{name}: clarify license path does not exist: {item['path']}")

    for name in sorted(set(clarify) - set(crates)):
        errors.append(f"deny.toml: clarify entry for unknown workspace crate {name}")

    if errors:
        for err in errors:
            print(f"FAIL {err}")
        print(f"check_deny_policy: {len(errors)} error(s)")
        return 1
    print(f"check_deny_policy: ok ({len(crates)} workspace crates covered)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
