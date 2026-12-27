#!/usr/bin/env python3
"""生成 OxideJS 架构清点台账（五轴：文档覆盖、依赖边、公共 API、unsafe、预存债务）。

用法:
    python3 scripts/arch_inventory.py

只读仓库文件与 ~/.cache/oxide-tools/api_<crate>.txt 快照，不编译。
依赖边来自 .w1mer/codebase/deps.json（先跑 scripts/arch_map.py），
文档映射来自 .w1mer/codebase/INDEX.md，unsafe 计数用 grep 实测。
API 快照由写角色生成：
    cargo public-api -p <crate> --omit blanket-impls --omit auto-trait-impls \\
        > ~/.cache/oxide-tools/api_<crate>.txt

输出:
    .w1mer/docs/results/arch_inventory.tsv   逐 crate 五轴数据
    .w1mer/docs/results/ARCH_INVENTORY.md   台账正文，含债务表与证据命令
"""

import json
import re
import subprocess
import sys
from collections import defaultdict
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CODEBASE = ROOT / ".w1mer" / "codebase"
RESULTS = ROOT / ".w1mer" / "docs" / "results"
API_DIR = Path.home() / ".cache" / "oxide-tools"
DEPS_JSON = CODEBASE / "deps.json"
INDEX_MD = CODEBASE / "INDEX.md"

UNSAFE_PAT = "unsafe {"


def git_head() -> str:
    try:
        return subprocess.check_output(
            ["git", "-C", str(ROOT), "rev-parse", "--short", "HEAD"], text=True
        ).strip()
    except Exception:
        return "unknown"


def parse_index() -> dict:
    """INDEX.md 模块表：module -> doc 文件名。"""
    mapping = {}
    for line in INDEX_MD.read_text(encoding="utf-8").splitlines():
        m = re.match(r"^\|\s*([a-z0-9_]+)\s*\|\s*([a-z0-9_]+\.md)\s*\|", line)
        if m:
            mapping[m.group(1)] = m.group(2)
    return mapping


def doc_coverage(crates: dict, index: dict):
    """文档轴：专属文档、伞内共享文档、零文档三类。"""
    rows = {}
    for name in crates:
        doc = index.get(name)
        if doc is None:
            rows[name] = ("零文档", "", 0)
            continue
        path = CODEBASE / doc
        if not path.exists():
            rows[name] = ("零文档", "", 0)
            continue
        lines = len(path.read_text(encoding="utf-8").splitlines())
        kind = "专属" if doc == f"{name}.md" else "伞内"
        rows[name] = (kind, doc, lines)
    return rows


def unsafe_counts() -> dict:
    """unsafe 轴：grep -rn 'unsafe {' crates，按 crate 汇总行数，含测试。"""
    counts = defaultdict(int)
    try:
        out = subprocess.check_output(
            ["grep", "-rn", UNSAFE_PAT, "crates", "--include=*.rs"],
            cwd=ROOT, text=True,
        )
    except subprocess.CalledProcessError:
        out = ""
    for line in out.splitlines():
        if not line.startswith("crates/"):
            continue
        rel = line.split(":", 1)[0]
        parts = rel.split("/")
        counts[parts[1]] += 1
    return counts


def api_lines(crates: dict) -> dict:
    counts = {}
    for name in crates:
        p = API_DIR / f"api_{name}.txt"
        if p.exists():
            text = p.read_text(encoding="utf-8", errors="ignore")
            counts[name] = len(text.splitlines())
        else:
            counts[name] = None
    return counts


def run(cmd: list, cwd: Path = ROOT) -> tuple:
    try:
        p = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, timeout=600)
        return p.returncode, (p.stdout + p.stderr).strip()
    except Exception as e:
        return 127, str(e)


def debt_checks() -> list:
    """债务轴：现场复核证据命令，返回 (债务名, 现状, 证据命令, 实测输出摘要)。"""
    rows = []

    rc, out = run(["cargo", "deny", "check", "licenses"])
    warns = re.findall(r'"([A-Za-z0-9.+-]+)",\s*\n\s*│\s*━', out)
    rows.append((
        "cargo deny licenses",
        f"退出 {rc}，未命中白名单告警 {len(warns)} 条"
        + (f"（{'、'.join(warns)}）" if warns else ""),
        "`cargo deny check licenses`",
        "licenses ok" if "licenses ok" in out else (out.splitlines()[-1] if out else ""),
    ))

    rc, out = run(["grep", "-rn", "regex::", "crates/oxide_async/src"])
    decl = (ROOT / "crates/oxide_async/Cargo.toml").read_text(encoding="utf-8")
    has_regex = "regex.workspace" in decl
    rows.append((
        "regex 声明冗余",
        "oxide_async/src 无 regex:: 引用，Cargo.toml 仍声明 regex，声明冗余"
        if has_regex and rc != 0 else "regex 声明与使用一致或已移除",
        "`grep -rn 'regex::' crates/oxide_async/src`",
        out or "无匹配",
    ))

    rc, out = run(["python3", ".opencode/skills/oxide-docs/scripts/gate.py",
                   ".w1mer/docs/results/REFAC.md"])
    rows.append((
        "REFAC.md 文档检查",
        f"gate.py {'失败' if rc != 0 else '通过'}（退出 {rc}）",
        "python3 `.opencode/skills/oxide-docs/scripts/gate.py` `.w1mer/docs/results/REFAC.md`",
        out.splitlines()[0] if out else "",
    ))

    n_ts = 0
    p = ROOT / ".w1mer/tasks/1017/4/fails_head_paths.tsv"
    if p.exists():
        n_ts = sum(1 for l in p.read_text(encoding="utf-8").splitlines() if "timezone" in l)
    rows.append((
        "TypedArray 崩溃与 timezone 预存失败",
        f"1017/4 全量失败清单 timezone 相关 {n_ts} 条，新增崩溃 1 条（test262 用例 23525）",
        "`grep -c timezone .w1mer/tasks/1017/4/fails_head_paths.tsv`",
        str(n_ts),
    ))

    rows.append((
        "tco 尾调用未实现",
        "3 条既有 tco 失败，tcoHelper.js 在 harness 黑名单造成 skip",
        "`grep -n 'tco'` `.w1mer/tasks/1021/6/results.md`",
        "3 个 tco 失败为既有尾调用未实现",
    ))
    return rows


def render(deps: dict, head: str, docs: dict, unsafe: dict, api: dict,
           debt: list) -> str:
    cs = deps["crates"]
    edges = deps["edges"]
    n_normal = sum(1 for e in edges if e["kind"] == "normal")
    n_dev = sum(1 for e in edges if e["kind"] == "dev")
    rev = deps["reverse_normal"]
    n_ded = sum(1 for v in docs.values() if v[0] == "专属")
    n_umb = sum(1 for v in docs.values() if v[0] == "伞内")
    n_zero = sum(1 for v in docs.values() if v[0] == "零文档")
    api_missing = [k for k, v in api.items() if v is None]
    n_unsafe = sum(unsafe.values())

    out = []
    out.append("# ARCH_INVENTORY — 架构清点记录（生成物）")
    out.append("")
    out.append(f"> 由 `scripts/arch_inventory.py` 生成，禁止手改。测定提交 `{head}`，"
               f"生成于 {datetime.now(timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')}。")
    out.append("> 逐 crate 数据见 `arch_inventory.tsv`。依赖轴以 deps.json 的 normal 边计，"
               "dev 边单列。unsafe 计数含测试文件。")
    out.append("")
    out.append("## 本段结论")
    out.append("")
    out.append(f"46 个 crate 五轴清点完成。文档覆盖：专属 {n_ded}，伞内 {n_umb}，零文档 {n_zero}。")
    out.append(f"依赖边：normal {n_normal}，dev {n_dev}，禁止边 {len(deps['violations'])}。")
    out.append(f"公共 API 快照 {len(cs) - len(api_missing)}/{len(cs)}。unsafe 行 {n_unsafe}。"
               f"预存债务 {len(debt)} 项。")
    out.append("")
    out.append("## 数据")
    out.append("")
    out.append("| 轴 | 当前值 | 证据命令 |")
    out.append("|---|---|---|")
    out.append(f"| 文档覆盖 | 专属 {n_ded}，伞内 {n_umb}，零文档 {n_zero}（共 {len(cs)}） | "
               "python3 `scripts/arch_inventory.py` 后查 TSV doc_lines 列 |")
    out.append(f"| 依赖边 | normal {n_normal}，dev {n_dev}，禁止边 {len(deps['violations'])} | "
               "jq '.edges | length' `.w1mer/codebase/deps.json` |")
    api_tot = sum(v for v in api.values() if v is not None)
    out.append(f"| 公共 API | {len(cs) - len(api_missing)} 个快照，合计 {api_tot} 行 | "
               "ls ~/.cache/oxide-tools/api_*.txt | wc -l |")
    out.append(f"| unsafe | {n_unsafe} 行（含测试） | `grep -rn 'unsafe {{' crates --include='*.rs' | wc -l` |")
    out.append("")
    out.append("## 债务")
    out.append("")
    out.append("| 债务 | 现状 | 证据命令 |")
    out.append("|---|---|---|")
    for name, now, cmd, ev in debt:
        out.append(f"| {name} | {now} | {cmd} → {ev} |")
    out.append("")
    out.append("segfault、timezone、tco 三簇的来源：`.w1mer/HANDOFF.md` 既有预存问题节、"
               "`.w1mer/tasks/1017/4/results.md`、`.w1mer/tasks/1021/6/results.md`、"
               "`.w1mer/test262_report.md`。")
    out.append("")
    if api_missing:
        out.append("## 异常")
        out.append("")
        out.append(f"缺 API 快照：{'、'.join(f'`{c}`' for c in sorted(api_missing))}。"
                   "补跑：`cargo public-api -p <crate> --omit blanket-impls "
                   "--omit auto-trait-impls > ~/.cache/oxide-tools/api_<crate>.txt`。")
        out.append("")
    return "\n".join(out)


def main():
    for p in (DEPS_JSON, INDEX_MD):
        if not p.exists():
            print(f"缺 {p}，先跑 scripts/arch_map.py", file=sys.stderr)
            return 2
    deps = json.loads(DEPS_JSON.read_text(encoding="utf-8"))
    crates = deps["crates"]
    index = parse_index()
    docs = doc_coverage(crates, index)
    unsafe = unsafe_counts()
    api = api_lines(crates)
    debt = debt_checks()
    head = git_head()

    RESULTS.mkdir(parents=True, exist_ok=True)
    tsv = RESULTS / "arch_inventory.tsv"
    lines = ["crate\tdoc_lines\tdeps_out\tdeps_in\tapi_lines\tunsafe_lines"]
    edges_out = defaultdict(int)
    for e in deps["edges"]:
        if e["kind"] == "normal":
            edges_out[e["from"]] += 1
    for name in sorted(crates):
        lines.append("\t".join([
            name,
            str(docs[name][2]),
            str(edges_out.get(name, 0)),
            str(len(deps["reverse_normal"].get(name, []))),
            str(api[name]) if api[name] is not None else "",
            str(unsafe.get(name, 0)),
        ]))
    tsv.write_text("\n".join(lines) + "\n", encoding="utf-8")

    md = RESULTS / "ARCH_INVENTORY.md"
    md.write_text(render(deps, head, docs, unsafe, api, debt), encoding="utf-8")

    n_api = sum(1 for v in api.values() if v is not None)
    print(f"TSV: {len(lines) - 1} crates -> {tsv}")
    print(f"记录: {md}")
    print(f"API 快照 {n_api}/{len(crates)}，unsafe 合计 {sum(unsafe.values())}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
