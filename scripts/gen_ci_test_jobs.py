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

统计只依赖 Python 3.11+ 标准库，不调用 `cargo`，可在未安装 Rust 工具链的 meta job
中运行。参数按 CI 实测耗时校准，测试分布变化后重跑一次 CI 读各 job 时长再调。用法：
`gen_ci_test_jobs.py [--check] [仓库根目录，缺省当前目录]`。
传入 `--check` 时只校验 ci-test.yml 是否与当前测试分布一致，不写文件；不一致时退出码 1。
"""

import math
import re
import sys
import tomllib
from pathlib import Path

argv = sys.argv[1:]
CHECK_ONLY = "--check" in argv
ARGS = [a for a in argv if a != "--check"]
REPO = Path(ARGS[0] if ARGS else ".").resolve()
CI = REPO / ".github/workflows/ci-test.yml"
MARK_BEGIN = "# === AUTO-GENERATED: group 条目（gen_ci_test_jobs.py 生成，勿手改）==="
MARK_END = "# === END AUTO-GENERATED ==="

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


def discover_test_targets(cdir: Path) -> list[tuple[str, Path]]:
    """按 Cargo 规则列出 crate 的集成测试目标（目标名, 源文件）。"""
    targets: list[tuple[str, Path]] = []
    explicit_names: set[str] = set()
    explicit_paths: set[Path] = set()

    manifest_path = cdir / "Cargo.toml"
    manifest: dict = {}
    if manifest_path.is_file():
        try:
            with manifest_path.open("rb") as f:
                manifest = tomllib.load(f)
        except (OSError, tomllib.TOMLDecodeError):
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


def main() -> int:
    if not CI.is_file():
        print(f"gen_ci_test_jobs: 找不到 {CI}", file=sys.stderr)
        return 1

    groups = []   # {"name": str, "tests": int, "cost": float, "args": str}
    units = []    # 未切分的整 crate 单元

    for cdir in sorted((REPO / "crates").iterdir()):
        if not cdir.is_dir():
            continue
        name = cdir.name
        src_tests = count_dir(cdir / "src")
        test_files = sorted(
            ((target, count_file(path))
             for target, path in discover_test_targets(cdir)),
            key=lambda x: (-x[1], x[0]),
        )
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

    # 生成 group: YAML 列表（仅 group 条目，os 列表与 job 骨架在生成段之外）
    generated = "".join(
        f'          - name: {g["name"]}\n'
        f'            args: "{g["args"]}"\n'
        for g in groups
    )

    text = CI.read_text()
    lines = text.splitlines(keepends=True)
    begin = end = None
    for i, line in enumerate(lines):
        if line.rstrip("\n") == MARK_BEGIN:
            begin = i
        elif line.rstrip("\n") == MARK_END:
            end = i
    if begin is None or end is None:
        print("gen_ci_test_jobs: ci-test.yml 缺 AUTO-GENERATED 标记", file=sys.stderr)
        return 1

    new = "".join(lines[: begin + 1]) + generated + "".join(lines[end:])
    if new != text:
        if CHECK_ONLY:
            print(
                "gen_ci_test_jobs: ci-test.yml 已过期，请运行 python3 scripts/gen_ci_test_jobs.py 并提交更新",
                file=sys.stderr,
            )
            return 1
        CI.write_text(new)

    total_tests = sum(g["tests"] for g in groups)
    print(f"gen_ci_test_jobs: 总用例 {total_tests}，分 {len(groups)} 组")
    for g in groups:
        print(f'  {g["name"]}（{g["tests"]} 用例，cost {g["cost"]:.0f}）: {g["args"]}')
    return 0


if __name__ == "__main__":
    sys.exit(main())
