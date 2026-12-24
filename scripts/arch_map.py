#!/usr/bin/env python3
"""生成 OxideJS 的快速定位图（ARCH_MAP）与机器可读依赖图（deps.json）。

用法:
    python3 scripts/arch_map.py [--cochange-commits N]

只读仓库文件，不编译、不联网。输出:
    .w1mer/codebase/ARCH_MAP.md   一页纸定位图（给 subagent 读）
    .w1mer/codebase/deps.json     依赖边、反向边、层号、共改对（给脚本查）

设计目标：subagent 先读 ARCH_MAP（约 100 行），再按需读命中的模块文档小节与
源码函数，避免一次读入全部 codebase 模块文档。
"""

import argparse
import json
import re
import subprocess
import sys
import tomllib
from collections import Counter, defaultdict
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
OUT_DIR = ROOT / ".w1mer" / "codebase"
DOC_DIR = OUT_DIR

FORBIDDEN_NORMAL_EDGES = {
    ("oxide_builtins", "oxide_vm"),
    ("oxide_cfg", "oxide_vm"),
    ("oxide_liveness", "oxide_vm"),
    ("oxide_dce", "oxide_vm"),
    ("oxide_regalloc", "oxide_vm"),
    ("oxide_ir", "oxide_emit"),
}


def read_manifest(path: Path):
    with open(path, "rb") as f:
        return tomllib.load(f)


def internal(dep: str) -> bool:
    return dep.startswith("oxide_")


def crate_role(name: str) -> str:
    doc = DOC_DIR / f"{name}.md"
    if not doc.exists():
        return "—"
    first = doc.read_text(encoding="utf-8").splitlines()[0]
    body = first[2:].strip() if first.startswith("# ") else first
    for sep in (" — ", "：", ": ", " - "):
        if sep in body:
            return body.split(sep, 1)[1].strip()
    return "—"


def count_code(crate_dir: Path):
    loc_src = loc_test = files = tests = 0
    for p in crate_dir.rglob("*.rs"):
        rel = p.relative_to(crate_dir).as_posix()
        text = p.read_text(encoding="utf-8", errors="ignore")
        n = text.count("\n") + (1 if text and not text.endswith("\n") else 0)
        is_test = "/tests/" in f"/{rel}" or p.name == "tests.rs" or rel.startswith("tests/")
        if is_test:
            loc_test += n
        else:
            loc_src += n
            files += 1
        tests += len(re.findall(r"#\[(?:[a-zA-Z_]+::)?test\]", text))
    return loc_src, loc_test, files, tests


def git_head() -> str:
    try:
        return subprocess.check_output(
            ["git", "-C", str(ROOT), "rev-parse", "--short", "HEAD"], text=True
        ).strip()
    except Exception:
        return "unknown"


def cochange(limit_commits: int):
    """最近 N 个提交里，crates/ 下 src 文件的两两同改次数。"""
    try:
        out = subprocess.check_output(
            ["git", "-C", str(ROOT), "log", f"-n{limit_commits}", "--name-only",
             "--pretty=format:__C__", "--", "crates/"],
            text=True, errors="ignore",
        )
    except Exception:
        return []
    commits, cur = [], []
    for line in out.splitlines():
        if line == "__C__":
            if cur:
                commits.append(cur)
            cur = []
        elif line.strip():
            cur.append(line.strip())
    if cur:
        commits.append(cur)
    pairs = Counter()
    for files in commits:
        src = [f for f in files if re.match(r"^crates/[^/]+/src/.+\.rs$", f)]
        src = sorted(set(src))
        if len(src) < 2 or len(src) > 25:
            continue
        for i in range(len(src)):
            for j in range(i + 1, len(src)):
                pairs[(src[i], src[j])] += 1
    return [[a, b, n] for (a, b), n in pairs.most_common(60)]


def build():
    root_manifest = read_manifest(ROOT / "Cargo.toml")
    members = root_manifest["workspace"]["members"]
    crates = {}
    edges = []
    for m in members:
        manifest = read_manifest(ROOT / m / "Cargo.toml")
        name = manifest["package"]["name"]
        deps = {
            "normal": sorted(k for k in manifest.get("dependencies", {}) if internal(k)),
            "dev": sorted(k for k in manifest.get("dev-dependencies", {}) if internal(k)),
            "build": sorted(k for k in manifest.get("build-dependencies", {}) if internal(k)),
        }
        loc_src, loc_test, files, tests = count_code(ROOT / m)
        crates[name] = {
            "name": name,
            "path": m,
            "role": crate_role(name),
            "doc": f".w1mer/codebase/{name}.md" if (DOC_DIR / f"{name}.md").exists() else None,
            "doc_lines": (len((DOC_DIR / f"{name}.md").read_text(encoding="utf-8").splitlines())
                          if (DOC_DIR / f"{name}.md").exists() else 0),
            "loc_src": loc_src,
            "loc_test": loc_test,
            "files": files,
            "tests": tests,
            "deps": deps,
        }
        for kind in ("normal", "dev", "build"):
            for d in deps[kind]:
                if d in crates or d.startswith("oxide_"):
                    edges.append({"from": name, "to": d, "kind": kind})

    # 层号：normal 依赖的最长路径
    layer = {}

    def calc(name, stack=()):
        if name in layer:
            return layer[name]
        if name in stack:
            return 0
        deps = [d for d in crates[name]["deps"]["normal"] if d in crates]
        layer[name] = 0 if not deps else 1 + max(calc(d, stack + (name,)) for d in deps)
        return layer[name]

    for name in crates:
        calc(name)

    rev = defaultdict(list)
    for e in edges:
        if e["kind"] == "normal":
            rev[e["to"]].append(e["from"])

    violations = [f"{a} -> {b}" for (a, b) in FORBIDDEN_NORMAL_EDGES
                  if any(e["from"] == a and e["to"] == b and e["kind"] == "normal" for e in edges)]

    deps_json = {
        "head": git_head(),
        "generated": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "crates": crates,
        "edges": edges,
        "reverse_normal": {k: sorted(v) for k, v in rev.items()},
        "layer": layer,
        "violations": violations,
        "cochange": cochange(600),
    }
    return deps_json


def render(d: dict) -> str:
    cs = d["crates"]
    layer = d["layer"]
    rev = d["reverse_normal"]
    out = []
    out.append("# ARCH_MAP — OxideJS 快速定位图（生成物）")
    out.append("")
    out.append(f"> 由 `scripts/arch_map.py` 生成，禁止手改。HEAD `{d['head']}`，"
               f"生成于 {d['generated']}。")
    out.append("> 读取顺序：本文件 → `where.py doc <crate>` 看章节 → 只读命中的小节 → "
               "`where.py sym <名字>` 定位函数。")
    total_doc_lines = sum(c["doc_lines"] for c in cs.values())
    out.append(f"> 全部模块文档合计约 {total_doc_lines} 行，**不要一次读完**。")
    out.append("")

    out.append("## 30 秒管线")
    out.append("")
    out.append("```text")
    out.append("源码 → oxide_parser → Program")
    out.append("     → oxide_emit → IRFunction")
    out.append("     → oxide_fold（无条件）")
    out.append("     → [可选] oxide_dce（保守）→ oxide_cfg → oxide_liveness")
    out.append("       → oxide_dce（精确）→ oxide_regalloc → CFG/活集重算 → encode_call_window")
    out.append("     → oxide_ir::lower → CompiledModule")
    out.append("     → flatten_submodules")
    out.append("     → oxide_vm 执行（oxide_builtins 经 VmHost 提供原生方法）")
    out.append("```")
    out.append("")

    out.append("## Crate 地图")
    out.append("")
    out.append("| 层 | crate | 角色 | src 行 | 文件 | test | 出边 | 入边 | 模块文档行 |")
    out.append("|---:|---|---|---:|---:|---:|---|---|---:|")
    for name in sorted(cs, key=lambda n: (layer.get(n, 99), n)):
        c = cs[name]
        out.append(f"| {layer.get(name, '?')} | `{name}` | {c['role']} | {c['loc_src']} | "
                   f"{c['files']} | {c['tests']} | {len(c['deps']['normal'])} | "
                   f"{len(rev.get(name, []))} | {c['doc_lines']} |")
    out.append("")

    out.append("## 入口链路")
    out.append("")
    out.append("- CLI：`oxide_cli` → `oxide_engine::Engine` → `oxide_compiler` → `oxide_vm`")
    out.append("- test262：`oxide_test262` → `oxide_engine` → 同一编译与执行栈")
    out.append("- 编译缓存：`oxide_compiler::compiled_module_hash` → `CodeForge`（`oxide_kernel`）")
    out.append("")

    out.append("## 改哪里（先读再动手）")
    out.append("")
    out.append("| 任务 | 第一处 | 第二处 | 验证 |")
    out.append("|---|---|---|---|")
    routes = [
        ("新增/修改 opcode", "`oxide_bytecode` opcode 与 OpSemantics 表",
         "`oxide_ir` inst_* / lower、`oxide_emit`、`oxide_vm` 分发",
         "`cargo nextest run -p oxide_bytecode -p oxide_ir`"),
        ("IR 指令契约", "`oxide_ir/src/contract.rs`", "pass 侧消费点",
         "`cargo nextest run -p oxide_ir -p oxide_dce -p oxide_liveness`"),
        ("CFG / 活跃性 / DCE", "`oxide_cfg`、`oxide_liveness`、`oxide_dce`",
         "`oxide_compiler/src/compiler.rs` 管线顺序", "对应 crate 单测"),
        ("寄存器分配 / 上限 253", "`oxide_regalloc`（pre-color、call window）",
         "`oxide_ir` 的 Reg/This/NewTarget 编码", "`cargo nextest run -p oxide_regalloc`"),
        ("属性 / Shape / 对象模型", "`oxide_types`（JsObject、Shape）",
         "`oxide_kernel` forge、`oxide_vm/vm_props.rs`", "`cargo nextest run -p oxide_types -p oxide_vm`"),
        ("GC / 对象生命周期", "`oxide_vm/session_gc`", "`oxide_types` 对象侧三入口、native 载荷盒",
         "`cargo nextest run -p oxide_vm -E 'test~gc'` 加 ASan 门"),
        ("内置对象方法", "`oxide_builtins/<domain>.rs`", "`oxide_runtime_api` VmHost、绑定层",
         "`cargo nextest run -p oxide_builtins`"),
        ("编译错误 / 错误文案", "`oxide_parser/src/error.rs`", "`oxide_emit`、`oxide_compiler`",
         "`cargo nextest run -p oxide_emit -p oxide_compiler`"),
        ("test262 判定", "`oxide_test262/src/judge.rs`", "`runner.rs` 配置",
         "`cargo nextest run -p oxide_test262`"),
        ("入口 / CLI / server", "`oxide_cli`、`oxide_engine`", "`oxide_net`",
         "`cargo nextest run -p oxide_cli`"),
        ("bench / 基线", "`oxide_cli` bench 子系统", "`benchmark_baseline.json`",
         "`target/debug/oxide bench js --filter <case>`"),
    ]
    for row in routes:
        out.append("| " + " | ".join(row) + " |")
    out.append("")

    out.append("## 读取预算（硬规则）")
    out.append("")
    out.append("1. 先读本文件；任务不涉及工具链或依赖时，不要重读 `STACK`/`STRUCTURE`。")
    out.append("2. 模块文档只读 `where.py doc <crate>` 列出的相关小节；默认只读"
               "「Responsibilities / Key types / Internal data flow」。")
    out.append("3. 源码先 `where.py sym <名字>`；只打开命中定义前后 40 行，"
               "不要整文件读入超过 200 行。")
    out.append("4. 测试用 `cargo nextest list -p <crate> | grep <关键词>`，"
               "不要靠读测试文件找用例。")
    out.append("5. 已提交代码用 `w1mer show`，不要读工作树。")
    out.append("6. 单任务累计读入超过 1200 行时停下，向 orchestrator 报告缺什么。")
    out.append("")

    out.append("## 禁止整读")
    out.append("")
    out.append("- `tests/test262/`（语料）、`target/`、`third_party/tzdb/`。")
    out.append("- `benchmark_baseline.json`（用 `jq` 或 `--filter` 取单项）。")
    out.append("- `crates/*/tests/**/*.rs`（含 suite 子目录，suite 成员见各 `main.rs` 的 `mod` 声明；"
               "用 `--test` 名过滤，按需读命中用例）。")
    out.append("")

    if d["violations"]:
        out.append("## 依赖方向告警")
        out.append("")
        for v in d["violations"]:
            out.append(f"- 禁止边：{v}")
        out.append("")

    out.append("## 高频共改对（最近 600 个提交）")
    out.append("")
    out.append("| 文件 A | 文件 B | 同改次数 |")
    out.append("|---|---|---:|")
    for a, b, n in d["cochange"][:15]:
        out.append(f"| `{a}` | `{b}` | {n} |")
    out.append("")
    out.append("> 共改对用于影响面判断：改 A 前先看 B 是否同批需要同步。")
    out.append("")
    return "\n".join(out)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--cochange-commits", type=int, default=600)
    args = ap.parse_args()
    if not (ROOT / "Cargo.toml").exists():
        print("不在仓库根目录", file=sys.stderr)
        return 2
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    d = build()
    (OUT_DIR / "ARCH_MAP.md").write_text(render(d), encoding="utf-8")
    (OUT_DIR / "deps.json").write_text(json.dumps(d, ensure_ascii=False, indent=1),
                                       encoding="utf-8")
    print(f"ARCH_MAP: {len(d['crates'])} crates, {len(d['edges'])} edges, "
          f"{len(d['violations'])} violations")
    print(f"写出 {OUT_DIR / 'ARCH_MAP.md'}")
    print(f"写出 {OUT_DIR / 'deps.json'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
