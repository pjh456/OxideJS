#!/usr/bin/env python3
"""按各 crate 的真实测试分布生成 ci-test.yml 的并行测试 matrix。

旧版只统计每个 crate `src/` 下的 `#[test]`，漏掉 `tests/` 集成测试，把 oxide_vm
（`src` 199 + `tests` 3733 = 3932 用例、159 个测试二进制）当成 199 用例的轻量 crate，
导致 vm 分片成为长板。本版口径与分组如下：

- 用例数按整个 crate 统计：`src/` 内的单元用例，加上 Cargo 真实测试目标里的用例。
- 测试目标按 Cargo 的发现规则确定：自动发现的 `tests/*.rs` 与 `tests/*/main.rs`，
  以及各 crate `Cargo.toml` 中显式 `[[test]]` 的 `name`/`path`（`autotests = false`
  时跳过自动发现）。显式目标以 Cargo 目标名为准，按路径去重，不硬编码文件名。
- 只统计会实际运行的测试：解析时跳过注释与字符串字面量，并把 `#[test]` 所在属性组
  里的 `#[ignore]` 视为不运行（无论属性先后与换行），与 nextest 默认行为一致。
- 分组按「用例数 + 每个测试二进制的链接成本」计费：测试二进制无法被 sccache 缓存
  （non-cacheable 原因 crate-type），每轮都要重编/link，成本随二进制数增长。
- 测试目标多的大 crate 按测试目标切分：nextest 的 `--partition` 只切执行、不切编译
  （每个分片仍编译整包的全部二进制），改用显式 `--test <目标>` 选择，使每个分片只
  编译自己那部分二进制。
- 其余 crate 整 crate 贪心装箱（first-fit-decreasing）。
- 测试目标计数递归跟随 `mod name;` 声明：suite 目标（如 `tests/<suite>/main.rs`）把
  子模块文件的用例计入自身；内联 `mod name { ... }` 以 `{` 结尾，不跟随，用例由所在
  文件自身统计；`#[path = "..."]` 前缀的声明按相对当前文件的路径解析子模块。

统计只依赖 Python 3.11+ 标准库，不调用 `cargo`，可在未安装 Rust 工具链的 matrix job
中运行。参数按 CI 实测耗时校准，测试分布变化后重跑一次 CI 读各 job 时长再调。用法：
`gen_ci_test_jobs.py [--json | --validate] [仓库根目录，缺省当前目录]`。
`--json` 输出单行 JSON 数组（每项含 name 与 args），供 ci-test.yml 的 matrix job 写入
GITHUB_OUTPUT；`--validate` 校验测试目标文件存在、mod 子模块可解析、分组覆盖全部有用例
的目标，失败退出码 1；缺省模式打印人类可读的分组摘要。
"""

import json
import math
import re
import sys
from pathlib import Path

from oxide_repo import RepoError, load_toml, workspace_members

argv = sys.argv[1:]
JSON_MODE = "--json" in argv
VALIDATE_ONLY = "--validate" in argv
ARGS = [a for a in argv if a not in ("--json", "--validate")]
REPO = Path(ARGS[0] if ARGS else ".").resolve()

SPLIT_TARGETS_MIN = 20  # 测试目标（含 lib）不少于此值的 crate 按测试目标切分
TARGET_TESTS = 1000     # 重 crate 切分的每片用例数目标
PACK_TESTS = 700        # 轻 crate 装箱的每组用例数上限（偏小以免重编译的 crate 挤一组）
LINK_EQ = 8             # 每个测试二进制折算成多少用例的耗时（用于切分点取舍）

IDENT_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
SPECIAL_RE = re.compile(r"[/#\"']")


def skip_trivia(text: str, i: int, limit: int | None = None) -> int:
    """跳过空白、行注释与嵌套块注释，最多到 limit。"""
    n = len(text) if limit is None else min(limit, len(text))
    while i < n:
        c = text[i]
        if c.isspace():
            i += 1
        elif c == "/" and i + 1 < n and text[i + 1] == "/":
            nl = text.find("\n", i + 2)
            i = n if nl < 0 or nl >= n else nl + 1
        elif c == "/" and i + 1 < n and text[i + 1] == "*":
            depth = 1
            i += 2
            while i < n and depth:
                if text.startswith("/*", i):
                    depth += 1
                    i += 2
                elif text.startswith("*/", i):
                    depth -= 1
                    i += 2
                else:
                    i += 1
        else:
            break
    return i


def skip_string_at_quote(text: str, i: int) -> int:
    """跳过从 text[i] == '"' 开始的普通字符串或原始字符串。"""
    n = len(text)
    hashes = 0
    j = i - 1
    while j >= 0 and text[j] == "#":
        hashes += 1
        j -= 1
    if j >= 0 and text[j] == "r":
        before = j - 1
        if before >= 0 and text[before] in "bc":
            before -= 1
        if before < 0 or not (text[before].isalnum() or text[before] == "_"):
            closing = '"' + "#" * hashes
            end = text.find(closing, i + 1)
            return n if end < 0 else end + len(closing)
    i += 1
    while i < n:
        c = text[i]
        if c == "\\":
            i += 2
        elif c == '"':
            return i + 1
        else:
            i += 1
    return n


def skip_char_literal(text: str, i: int) -> int | None:
    """text[i] 为单引号时，若它是字符字面量则返回结束位置，否则返回 None（生命周期）。"""
    n = len(text)
    j = i + 1
    if j >= n:
        return None
    if text[j] == "\\":
        k = j + 1
        if k >= n:
            return None
        if text[k] == "u" and k + 1 < n and text[k + 1] == "{":
            close = text.find("}", k + 2)
            if close >= 0 and close + 1 < n and text[close + 1] == "'":
                return close + 2
            return None
        if text[k] == "x":
            if k + 3 < n and text[k + 3] == "'":
                return k + 4
            return None
        if k + 1 < n and text[k + 1] == "'":
            return k + 2
        return None
    if text[j] in "'\n":
        return None
    if j + 1 < n and text[j + 1] == "'":
        return j + 2
    return None


def attr_kind(text: str, start: int, end: int) -> str | None:
    """识别属性路径：test / ignore / 其他。"""
    k = skip_trivia(text, start, end)
    if k + 1 < end and text[k] == ":" and text[k + 1] == ":":
        k = skip_trivia(text, k + 2, end)
    segments = []
    while k < end:
        m = IDENT_RE.match(text, k, end)
        if not m:
            break
        segments.append(m.group(0))
        k = skip_trivia(text, m.end(), end)
        if k + 1 < end and text[k] == ":" and text[k + 1] == ":":
            k = skip_trivia(text, k + 2, end)
            continue
        break
    if segments in (["test"], ["tokio", "test"]):
        return "test"
    if segments == ["ignore"]:
        return "ignore"
    return None


def parse_attr(text: str, i: int) -> tuple[int, str | None] | None:
    """解析 text[i] 处的 `#[...]` 外层属性，返回 (结束位置, 属性类别)。"""
    n = len(text)
    if text[i] != "#":
        return None
    j = skip_trivia(text, i + 1)
    if j >= n or text[j] != "[":
        return None
    k = j + 1
    depth = 1
    while k < n:
        c = text[k]
        if c == "/" and k + 1 < n:
            if text[k + 1] == "/":
                nl = text.find("\n", k + 2)
                k = n if nl < 0 else nl + 1
                continue
            if text[k + 1] == "*":
                depth_c = 1
                k += 2
                while k < n and depth_c:
                    if text.startswith("/*", k):
                        depth_c += 1
                        k += 2
                    elif text.startswith("*/", k):
                        depth_c -= 1
                        k += 2
                    else:
                        k += 1
                continue
        if c == '"':
            k = skip_string_at_quote(text, k)
            continue
        if c == "'":
            end = skip_char_literal(text, k)
            k = end if end is not None else k + 1
            continue
        if c == "[":
            depth += 1
        elif c == "]":
            depth -= 1
            if depth == 0:
                return k + 1, attr_kind(text, j + 1, k)
        k += 1
    return None


def count_rs_tests(text: str) -> int:
    """统计 Rust 源码中未被 #[ignore] 的 #[test]/#[tokio::test] 属性。"""
    n = len(text)
    i = 0
    count = 0
    pending = False
    has_test = False
    has_ignore = False

    def flush() -> None:
        nonlocal count, has_test, has_ignore
        if has_test and not has_ignore:
            count += 1
        has_test = False
        has_ignore = False

    while i < n:
        if pending:
            i = skip_trivia(text, i)
            if i >= n:
                break
            parsed = parse_attr(text, i)
            if parsed is not None:
                i, kind = parsed
                if kind == "test":
                    has_test = True
                elif kind == "ignore":
                    has_ignore = True
                continue
            flush()
            pending = False
        m = SPECIAL_RE.search(text, i)
        if m is None:
            break
        i = m.start()
        c = text[i]
        if c == "/" and i + 1 < n and text[i + 1] == "/":
            nl = text.find("\n", i + 2)
            i = n if nl < 0 else nl + 1
            continue
        if c == "/" and i + 1 < n and text[i + 1] == "*":
            i = skip_trivia(text, i)
            continue
        if c == '"':
            i = skip_string_at_quote(text, i)
            continue
        if c == "'":
            end = skip_char_literal(text, i)
            i = end if end is not None else i + 1
            continue
        parsed = parse_attr(text, i)
        if parsed is not None:
            i, kind = parsed
            has_test = kind == "test"
            has_ignore = kind == "ignore"
            pending = True
            continue
        i += 1
    if pending:
        flush()
    return count


def count_file(path: Path) -> int:
    try:
        return count_rs_tests(path.read_text(errors="ignore"))
    except OSError:
        return 0


def count_dir(path: Path) -> int:
    if not path.is_dir():
        return 0
    return sum(count_file(f) for f in sorted(path.rglob("*.rs")))


MOD_DECL_RE = re.compile(
    r'(?:#\[\s*path\s*=\s*"([^"]+)"\]\s*)?\bmod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;'
)
MOD_SCAN_RE = re.compile(r"\bmod\s+[A-Za-z_][A-Za-z0-9_]*\s*;|[/#\"']")


def find_mod_decls(text: str) -> list[tuple[str, str | None]]:
    """收集 `mod name;` 声明（可带 `#[path = "..."]` 前缀），跳过注释与字符串字面量。

    内联 `mod name { ... }` 不以分号收尾，不收集；其用例由所在文件自身统计。
    """
    n = len(text)
    i = 0
    names: list[str] = []
    while i < n:
        m = MOD_SCAN_RE.search(text, i)
        if m is None:
            break
        i = m.start()
        c = text[i]
        if c == "/" and i + 1 < n and text[i + 1] == "/":
            nl = text.find("\n", i + 2)
            i = n if nl < 0 else nl + 1
            continue
        if c == "/" and i + 1 < n and text[i + 1] == "*":
            i = skip_trivia(text, i)
            continue
        if c == '"':
            i = skip_string_at_quote(text, i)
            continue
        if c == "'":
            end = skip_char_literal(text, i)
            i = end if end is not None else i + 1
            continue
        dm = MOD_DECL_RE.match(text, i)
        if dm:
            names.append((dm.group(2), dm.group(1)))
            i = dm.end()
            continue
        i += 1
    return names


def count_target_tests(path: Path, target_roots: set[Path]) -> tuple[int, list[Path]]:
    """统计目标文件及其递归跟随的 mod 子模块的用例数。

    返回 (用例数, 缺失文件列表)。子模块按 Rust 规则解析为同目录同名 .rs 或
    同名目录下的 mod.rs，带 `#[path = "..."]` 时按该相对路径解析；都不存在时把候选
    路径记入缺失列表。子模块路径
    命中 target_roots（本 crate 某个测试目标的根文件）时跳过，由该目标单独
    计数，避免同一文件被计两次。模块环用 visited 集合挡住，不会重复计数。
    """
    count = 0
    missing: list[Path] = []
    visited: set[Path] = set()
    stack = [path]
    while stack:
        cur = stack.pop()
        key = cur.resolve()
        if key in visited:
            continue
        visited.add(key)
        try:
            text = cur.read_text(errors="ignore")
        except OSError:
            missing.append(cur)
            continue
        count += count_rs_tests(text)

        for name, mod_path in find_mod_decls(text):
            if mod_path is not None:
                candidates = [cur.parent / mod_path]
            else:
                candidates = [cur.parent / f"{name}.rs", cur.parent / name / "mod.rs"]
            sub = next((p for p in candidates if p.is_file()), None)
            if sub is None:
                missing.append(candidates[0])
            elif sub.resolve() in target_roots:
                continue
            else:
                stack.append(sub)
    return count, missing


def discover_test_targets(cdir: Path) -> list[tuple[str, Path]]:
    """按 Cargo 规则列出 crate 的集成测试目标（目标名, 源文件）。"""
    targets: list[tuple[str, Path]] = []
    explicit_names: set[str] = set()
    explicit_paths: set[Path] = set()

    manifest_path = cdir / "Cargo.toml"
    manifest: dict = {}
    if manifest_path.is_file():
        try:
            manifest = load_toml(manifest_path)
        except RepoError:
            manifest = {}
    for entry in manifest.get("test", []):
        if not isinstance(entry, dict):
            continue
        name = entry.get("name")
        if not isinstance(name, str) or not name:
            continue
        rel = entry.get("path")
        if isinstance(rel, str) and rel:
            path = cdir / rel
        else:
            candidates = [cdir / "tests" / f"{name}.rs",
                          cdir / "tests" / name / "main.rs"]
            path = next((p for p in candidates if p.is_file()), candidates[0])
        targets.append((name, path))
        explicit_names.add(name)
        explicit_paths.add(path.resolve())

    package = manifest.get("package", {})
    auto = package.get("autotests", True) if isinstance(package, dict) else True
    test_dir = cdir / "tests"
    if auto is not False and test_dir.is_dir():
        auto_names = set(explicit_names)
        for f in sorted(test_dir.glob("*.rs")):
            if f.is_file() and f.resolve() not in explicit_paths and f.stem not in auto_names:
                targets.append((f.stem, f))
                auto_names.add(f.stem)
        for f in sorted(test_dir.glob("*/main.rs")):
            if f.is_file() and f.resolve() not in explicit_paths and f.parent.name not in auto_names:
                targets.append((f.parent.name, f))
                auto_names.add(f.parent.name)
    return targets


def collect_crates() -> list[tuple[str, int, dict[str, int], list[str]]]:
    """扫描 workspace 中 crates/ 直属成员，返回 (crate 名, src 用例数, {目标名: 用例数}, 问题)。

    目标用例数递归跟随 mod 声明。显式 [[test]] 的源文件不存在时记问题并跳过该目标。
    """
    result: list[tuple[str, int, dict[str, int], list[str]]] = []
    # 矩阵只覆盖 crates/ 直属成员；嵌套子 crate 的用例计入各自直属父目录的扫描。
    crates_root = REPO / "crates"
    for cdir in sorted(d for d in workspace_members(REPO) if d.parent == crates_root):
        name = cdir.name
        src_tests = count_dir(cdir / "src")
        targets: dict[str, int] = {}
        problems: list[str] = []
        crate_targets = discover_test_targets(cdir)
        target_roots = {path.resolve() for _, path in crate_targets}
        for target, path in crate_targets:
            if not path.is_file():
                problems.append(f"{name}: 测试目标 {target} 的源文件不存在：{path}")
                continue
            count, missing = count_target_tests(path, target_roots)
            for m in missing:
                problems.append(f"{name}: 测试目标 {target} 的 mod 子模块不存在：{m}")
            targets[target] = count
        result.append((name, src_tests, targets, problems))
    return result


def build_groups(crates: list[tuple[str, int, dict[str, int], list[str]]]) -> list[dict]:
    """按 crate 的用例数与链接成本生成测试分组。"""
    groups = []   # {"name": str, "tests": int, "cost": float, "args": str}
    units = []    # 未切分的整 crate 单元

    for name, src_tests, targets, _ in crates:
        test_files = sorted(((t, c) for t, c in targets.items()),
                            key=lambda x: (-x[1], x[0]))
        total = src_tests + sum(c for _, c in test_files)
        if total == 0:
            continue  # 无用例的 crate 不进测试矩阵（其 lib 仍由 build job 编译）

        if len(test_files) >= SPLIT_TARGETS_MIN:
            parts = max(1, math.ceil(total / TARGET_TESTS))
            shards = [[] for _ in range(parts)]
            sums = [0] * parts
            for i, (target, cnt) in enumerate(test_files):
                idx = i % parts  # 按用例数降序轮转，均衡各片
                shards[idx].append(target)
                sums[idx] += cnt
            lib_idx = sums.index(min(sums))  # lib 测试（src）挂到最轻的一片
            for p in range(parts):
                args = ["-p", name]
                if p == lib_idx and src_tests > 0:
                    args.append("--lib")
                for target in shards[p]:
                    args += ["--test", target]
                groups.append({
                    "name": f"{name}-{p + 1}",
                    "tests": sums[p] + (src_tests if p == lib_idx else 0),
                    "cost": sums[p] + LINK_EQ * len(shards[p]),
                    "args": " ".join(args),
                })
        else:
            bins = len(test_files) + (1 if src_tests > 0 else 0)
            units.append({"crate": name, "tests": total,
                          "cost": total + LINK_EQ * bins})

    # 未切分 crate 贪心装箱：按用例数降序 first-fit-decreasing，容量 PACK_TESTS。
    units.sort(key=lambda u: -u["tests"])
    packed = []
    for u in units:
        for g in packed:
            if g["tests"] + u["tests"] <= PACK_TESTS:
                g["crates"].append(u["crate"])
                g["tests"] += u["tests"]
                g["cost"] += u["cost"]
                break
        else:
            packed.append({"crates": [u["crate"]], "tests": u["tests"],
                           "cost": u["cost"]})
    for i, g in enumerate(sorted(packed, key=lambda g: -g["tests"]), start=1):
        groups.append({
            "name": f"pack-{i}",
            "tests": g["tests"],
            "cost": g["cost"],
            "args": " ".join(f"-p {c}" for c in g["crates"]),
        })
    return groups


def validate(crates: list[tuple[str, int, dict[str, int], list[str]]],
             groups: list[dict]) -> int:
    """校验测试目标存在、mod 子模块可解析、分组覆盖全部有用例的目标。"""
    errs = [p for _, _, _, problems in crates for p in problems]

    target_counts = {(c, t): n for c, _, ts, _ in crates for t, n in ts.items()}
    explicit: set[tuple[str, str]] = set()  # --test 显式选中的 (crate, 目标)
    whole: set[str] = set()                 # 只带 -p、无 --test 的整 crate 覆盖
    for g in groups:
        toks = g["args"].split()
        group_crates: list[str] = []
        cur: str | None = None
        selected = set()
        i = 0
        while i < len(toks):
            if toks[i] == "-p":
                cur = toks[i + 1]
                group_crates.append(cur)
                i += 2
            elif toks[i] == "--test":
                selected.add((cur, toks[i + 1]))
                i += 2
            else:
                i += 1
        explicit |= selected
        if not selected:
            whole.update(group_crates)
    for crate, tname in sorted(explicit):
        if (crate, tname) not in target_counts:
            errs.append(f"分组引用了未知的测试目标：{crate}/{tname}")
    for (crate, tname), n in sorted(target_counts.items()):
        if n > 0 and (crate, tname) not in explicit and crate not in whole:
            errs.append(f"{crate}/{tname} 有 {n} 个用例，但没有任何分组覆盖")

    group_total = sum(g["tests"] for g in groups)
    expect_total = sum(s + sum(ts.values()) for _, s, ts, _ in crates)
    if group_total != expect_total:
        errs.append(f"分组用例合计 {group_total} 与扫描合计 {expect_total} 不一致")

    if errs:
        for e in errs:
            print(f"gen_ci_test_jobs: {e}", file=sys.stderr)
        print(f"gen_ci_test_jobs: 校验失败，{len(errs)} 处问题", file=sys.stderr)
        return 1
    print(f"gen_ci_test_jobs: 校验通过，{len(groups)} 组，总用例 {group_total}，"
          "目标文件与 mod 子模块全部存在，分组覆盖全部有用例的目标")
    return 0


def main() -> int:
    crates = collect_crates()
    groups = build_groups(crates)
    problems = [p for _, _, _, ps in crates for p in ps]

    if JSON_MODE:
        if problems:
            for p in problems:
                print(f"gen_ci_test_jobs: {p}", file=sys.stderr)
            return 1
        print(json.dumps([{"name": g["name"], "args": g["args"]} for g in groups],
                         separators=(",", ":")))
        return 0

    if VALIDATE_ONLY:
        return validate(crates, groups)

    total_tests = sum(g["tests"] for g in groups)
    print(f"gen_ci_test_jobs: 总用例 {total_tests}，分 {len(groups)} 组")
    for g in groups:
        print(f'  {g["name"]}（{g["tests"]} 用例，cost {g["cost"]:.0f}）: {g["args"]}')
    return 0


if __name__ == "__main__":
    sys.exit(main())
