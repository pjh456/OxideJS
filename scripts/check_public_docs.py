#!/usr/bin/env python3
"""Check public documentation links, crate coverage, language, and budgets.

Usage: python3 scripts/check_public_docs.py
Read-only; no build or network access.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / "docs"
ARCH = DOCS / "architecture"

LINK_RE = re.compile(r"\[[^\]]*\]\(([^)]+)\)")
CJK_RE = re.compile(r"[\u3400-\u4dbf\u4e00-\u9fff]")


def markdown_files() -> list[Path]:
    files = [ROOT / "README.md", ROOT / "CONTRIBUTING.md", ROOT / "benchmark" / "README.md"]
    files.extend(sorted(DOCS.rglob("*.md")))
    return [p for p in files if p.exists()]


def check_links(files: list[Path]) -> list[str]:
    errors: list[str] = []
    for path in files:
        text = path.read_text(encoding="utf-8")
        for target in LINK_RE.findall(text):
            target = target.split()[0].strip("<>")
            if target.startswith(("http://", "https://", "mailto:", "#")):
                continue
            target = target.split("#", 1)[0]
            if not target:
                continue
            resolved = (path.parent / target).resolve()
            if not resolved.exists():
                errors.append(f"{path.relative_to(ROOT)}: broken link -> {target}")
    return errors


def check_architecture() -> list[str]:
    errors: list[str] = []
    index = ARCH / "README.md"
    if not index.exists():
        return ["docs/architecture/README.md is missing"]
    index_text = index.read_text(encoding="utf-8")
    crates = []
    for manifest in sorted((ROOT / "crates").glob("*/Cargo.toml")):
        crate = manifest.parent.name
        crates.append(crate)
        doc = ARCH / f"{crate}.md"
        if not doc.exists():
            errors.append(f"missing module doc: docs/architecture/{crate}.md")
        if f"{crate}.md" not in index_text:
            errors.append(f"architecture README does not link {crate}.md")
        if doc.exists():
            lines = doc.read_text(encoding="utf-8").splitlines()
            if len(lines) > 180:
                errors.append(f"docs/architecture/{crate}.md has {len(lines)} lines (limit 180)")
    for doc in sorted(ARCH.glob("oxide_*.md")):
        if doc.stem not in crates:
            errors.append(f"orphan module doc: {doc.relative_to(ROOT)}")
    overview = ARCH / "overview.md"
    if overview.exists() and len(overview.read_text(encoding="utf-8").splitlines()) > 260:
        errors.append("docs/architecture/overview.md exceeds 260 lines")
    if not (ARCH / "generated" / "deps.md").exists():
        errors.append("docs/architecture/generated/deps.md is missing")
    return errors


def check_language(files: list[Path]) -> list[str]:
    errors: list[str] = []
    for path in files:
        text = path.read_text(encoding="utf-8")
        if ".w1mer" in text:
            errors.append(f"{path.relative_to(ROOT)}: references .w1mer")
        if path.resolve() == (DOCS / "README-zh.md").resolve():
            continue
        # The root README may contain the [中文] language link label.
        check_text = text.replace("[中文]", "") if path.resolve() == (ROOT / "README.md").resolve() else text
        if CJK_RE.search(check_text):
            errors.append(f"{path.relative_to(ROOT)}: contains CJK characters")
    zh = DOCS / "README-zh.md"
    if zh.exists() and not CJK_RE.search(zh.read_text(encoding="utf-8")):
        errors.append("docs/README-zh.md: expected Chinese README translation")
    return errors


def main() -> int:
    files = markdown_files()
    errors = []
    errors.extend(check_links(files))
    errors.extend(check_architecture())
    errors.extend(check_language(files))
    if errors:
        for err in errors:
            print(f"FAIL {err}")
        print(f"check_public_docs: {len(errors)} error(s)")
        return 1
    print(f"check_public_docs: ok ({len(files)} markdown files)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
