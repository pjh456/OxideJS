#!/usr/bin/env python3
"""仓库工具脚本共用的 workspace 成员发现。

根 `Cargo.toml` 的 `[workspace] members` 是成员的唯一来源：字面量路径按
原样拼接，含 glob 字符的条目按 Cargo 规则展开（排序后取目录，空匹配报错）。
只依赖 Python 3.11+ 标准库。
"""

from __future__ import annotations

import tomllib
from pathlib import Path
from typing import Any


class RepoError(Exception):
    """workspace 清单无法安全解析时抛出。"""


def load_toml(path: Path) -> dict[str, Any]:
    """读取 TOML 文件，解析失败转 `RepoError`。"""
    try:
        with path.open("rb") as handle:
            return tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise RepoError(f"cannot parse {path}: {exc}") from exc


def expand_members(repo: Path, members: Any) -> list[Path]:
    """把 members 表条目展开为成员目录列表，保持表内顺序。"""
    if not isinstance(members, list) or not members:
        raise RepoError("workspace.members is missing or empty")
    dirs: list[Path] = []
    for entry in members:
        if not isinstance(entry, str) or not entry:
            raise RepoError(f"invalid workspace member: {entry!r}")
        if any(ch in entry for ch in "*?["):
            matches = sorted(p for p in repo.glob(entry) if p.is_dir())
            if not matches:
                raise RepoError(f"workspace member glob matched nothing: {entry}")
            dirs.extend(matches)
        else:
            dirs.append(repo / entry)
    return dirs


def workspace_members(repo: Path) -> list[Path]:
    """根 workspace 的成员目录（含嵌套成员），按 members 表顺序。"""
    root = load_toml(repo / "Cargo.toml")
    workspace = root.get("workspace")
    if not isinstance(workspace, dict):
        raise RepoError("root Cargo.toml has no [workspace] table")
    return expand_members(repo, workspace.get("members"))