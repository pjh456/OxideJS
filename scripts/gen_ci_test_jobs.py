#!/usr/bin/env python3
"""按各 crate 的真实测试分布生成 ci-test.yml 的并行测试 matrix。

旧版只统计每个 crate `src/` 下的 `#[test]`，漏掉 `tests/` 集成测试，把 oxide_vm
（`src` 199 + `tests` 3733 = 3932 用例、159 个测试二进制）当成 199 用例的轻量 crate，
导致 vm 分片成为长板。本版口径与分组如下：

- 用例数按整个 crate（`src/` 与 `tests/`）统计。
- 分组按「用例数 + 每个测试二进制的链接成本」计费：测试二进制无法被 sccache 缓存
  （non-cacheable 原因 crate-type），每轮都要重编/link，成本随二进制数增长。
- 测试目标多的大 crate 按测试目标切分：nextest 的 `--partition` 只切执行、不切编译
  （每个分片仍编译整包的全部二进制），改用显式 `--test <文件>` 选择，使每个分片只
  编译自己那部分二进制。
- 其余 crate 整 crate 贪心装箱（first-fit-decreasing）。

参数按 CI 实测耗时校准，测试分布变化后重跑一次 CI 读各 job 时长再调。用法：
`gen_ci_test_jobs.py [--check] [仓库根目录，缺省当前目录]`。
传入 `--check` 时只校验 ci-test.yml 是否与当前测试分布一致，不写文件；不一致时退出码 1。
"""

import math
import re
import sys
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

TEST_RE = re.compile(r"#\[(?:tokio::)?test\]")


def count_file(path: Path) -> int:
    try:
        return len(TEST_RE.findall(path.read_text(errors="ignore")))
    except OSError:
        return 0


def count_dir(path: Path) -> int:
    if not path.is_dir():
        return 0
    return sum(count_file(f) for f in path.rglob("*.rs"))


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
            ((f.stem, count_file(f)) for f in (cdir / "tests").glob("*.rs")),
            key=lambda x: (-x[1], x[0]),
        )
        total = src_tests + sum(c for _, c in test_files)
        if total == 0:
            continue  # 无用例的 crate 不进测试矩阵（其 lib 仍由 build job 编译）

        if len(test_files) >= SPLIT_TARGETS_MIN:
            parts = max(1, math.ceil(total / TARGET_TESTS))
            shards = [[] for _ in range(parts)]
            sums = [0] * parts
            for i, (stem, cnt) in enumerate(test_files):
                idx = i % parts  # 按用例数降序轮转，均衡各片
                shards[idx].append(stem)
                sums[idx] += cnt
            lib_idx = sums.index(min(sums))  # lib 测试（src）挂到最轻的一片
            for p in range(parts):
                args = ["-p", name]
                if p == lib_idx and src_tests > 0:
                    args.append("--lib")
                for stem in shards[p]:
                    args += ["--test", stem]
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
