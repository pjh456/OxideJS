#!/usr/bin/env python3
"""OxideJS 定位器：不读整文件的前提下回答「在哪、谁用、影响谁、读哪节」。

用法:
    python3 scripts/where.py sym <名字>          # 定义 + 引用 + 所属 crate
    python3 scripts/where.py crate <crate>       # 层号、角色、依赖、反向依赖、文档
    python3 scripts/where.py doc <crate>         # 模块文档的章节索引（按需读小节）
    python3 scripts/where.py impact <文件路径>   # 共改伙伴 + 测试命令 + 文档
    python3 scripts/where.py file <文件路径>     # 行数、pub 项、测试数、所属 crate
    python3 scripts/where.py ra <名字>           # 打印 RA MCP 的 definition/references 坐标
    python3 scripts/where.py pos <文件> <行> <符号>  # 打印 0-based line/character
    python3 scripts/where.py impls <Trait>       # 列出 impl ... for 行
    python3 scripts/where.py path <A> <B>        # crate 依赖路径（正向与反向）
    python3 scripts/where.py tests <crate> [词]  # 静态测试索引，不编译

依赖 `.w1mer/codebase/deps.json`（由 scripts/arch_map.py 生成）。缺文件时提示先跑
生成器。所有源码查询走 `git grep`，只覆盖已跟踪文件，不读工作树未跟踪内容。
"""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DOC_DIR = ROOT / ".w1mer" / "codebase"
DEPS = DOC_DIR / "deps.json"

DEF_PAT = (r"(^|[^A-Za-z0-9_])((pub(\([^)]*\))?\s+)?(async\s+)?(unsafe\s+)?"
           r"(fn|struct|enum|trait|type|const|static|macro_rules!)\s+{name}\b"
           r"|impl\s+.*\b{name}\b|mod\s+{name}\b)")


def load():
    if not DEPS.exists():
        sys.exit("缺 .w1mer/codebase/deps.json；先跑 python3 scripts/arch_map.py")
    return json.loads(DEPS.read_text(encoding="utf-8"))


def git_grep(pattern, pathspec="crates"):
    try:
        out = subprocess.check_output(
            ["git", "-C", str(ROOT), "grep", "-n", "-E", pattern, "--", pathspec],
            text=True, errors="ignore", stderr=subprocess.DEVNULL,
        )
    except subprocess.CalledProcessError:
        return []
    return [ln for ln in out.splitlines() if ln.strip()]


def crate_of(path: str):
    m = re.match(r"^crates/([^/]+)/", path)
    return m.group(1) if m else None


def fmt_hit(line: str):
    parts = line.split(":", 2)
    if len(parts) < 3:
        return line
    f, n, text = parts
    return f"{f}:{n}: {text.strip()[:160]}"


def cmd_sym(d, name):
    defs = git_grep(DEF_PAT.format(name=re.escape(name)))
    refs = git_grep(rf"\b{re.escape(name)}\b")
    print(f"符号 {name}：定义 {len(defs)} 处，引用 {len(refs)} 处")
    seen = set()
    for line in defs[:8]:
        key = line.split(":", 2)[0]
        print("  DEF " + fmt_hit(line))
        seen.add(line)
    uniq_refs = [r for r in refs if r not in seen]
    for line in uniq_refs[:12]:
        print("  USE " + fmt_hit(line))
    files = []
    for line in defs[:8] + uniq_refs[:12]:
        p = line.split(":", 1)[0]
        if p not in files:
            files.append(p)
    if files:
        print("涉及 crate：" + "、".join(sorted({c for c in map(crate_of, files) if c})))
        docs = sorted({D_ for c in {c for c in map(crate_of, files) if c}
                       for D_ in [d["crates"].get(c, {}).get("doc")] if D_})
        for doc in docs:
            print(f"  DOC {doc}")


def cmd_crate(d, name):
    c = d["crates"].get(name)
    if not c:
        sys.exit(f"未知 crate: {name}")
    print(f"{name}（层 {d['layer'].get(name)}，{c['path']}）")
    print(f"  角色: {c['role']}")
    print(f"  规模: src {c['loc_src']} 行 / {c['files']} 文件 / test {c['tests']} 个")
    print(f"  依赖: {', '.join(c['deps']['normal']) or '—'}")
    dev = ", ".join(c["deps"]["dev"])
    if dev:
        print(f"  dev-deps: {dev}")
    print(f"  被依赖: {', '.join(d['reverse_normal'].get(name, [])) or '—'}")
    if c.get("doc"):
        print(f"  文档: {c['doc']}（{c['doc_lines']} 行；用 doc 子命令看章节）")
    print(f"  验证: cargo nextest run -p {name}")


def cmd_doc(d, name):
    c = d["crates"].get(name)
    if not c or not c.get("doc"):
        sys.exit(f"{name} 没有模块文档")
    p = ROOT / c["doc"]
    lines = p.read_text(encoding="utf-8").splitlines()
    print(f"{c['doc']}（共 {len(lines)} 行，只读需要的小节）")
    for i, ln in enumerate(lines, 1):
        if ln.startswith("#"):
            print(f"  {i:4}  {ln}")


def cmd_impact(d, path):
    path = path.lstrip("./")
    c = crate_of(path)
    print(f"文件 {path}")
    if c:
        print(f"  所属 crate: {c}（层 {d['layer'].get(c)}）")
        print(f"  验证: cargo nextest run -p {c}")
        if d["crates"].get(c, {}).get("doc"):
            print(f"  文档: {d['crates'][c]['doc']}")
    partners = [x for x in d["cochange"] if path in (x[0], x[1])]
    if partners:
        print("  历史共改：")
        for a, b, n in partners[:10]:
            other = b if a == path else a
            print(f"    {other}（同改 {n} 次）")
    else:
        print("  历史共改：无记录")


def cmd_file(d, path):
    p = ROOT / path.lstrip("./")
    if not p.exists():
        sys.exit(f"文件不存在: {path}")
    text = p.read_text(encoding="utf-8", errors="ignore")
    lines = text.count("\n") + 1
    tests = len(re.findall(r"#\[(?:[a-zA-Z_]+::)?test\]", text))
    pubs = len(re.findall(r"^\s*pub(?:\([^)]*\))?\s+(?:fn|struct|enum|trait|type|const|static|mod)\s+", text, re.M))
    c = crate_of(path)
    print(f"{path}")
    print(f"  {lines} 行，pub 项 {pubs}，test {tests}")
    if c:
        print(f"  所属 crate: {c}")
        if d["crates"].get(c, {}).get("doc"):
            print(f"  文档: {d['crates'][c]['doc']}")


def cmd_pos(path: str, line_1based: int, symbol: str):
    p = ROOT / path.lstrip("./")
    if not p.exists():
        sys.exit(f"文件不存在: {path}")
    lines = p.read_text(encoding="utf-8", errors="ignore").splitlines()
    if line_1based < 1 or line_1based > len(lines):
        sys.exit(f"行号越界: {line_1based}")
    text = lines[line_1based - 1]
    col = text.find(symbol)
    if col < 0:
        sys.exit(f"第 {line_1based} 行找不到 {symbol!r}")
    print(f'file_path="{path}" line={line_1based - 1} character={col}')


def cmd_ra(d, name):
    """打印第一次定义命中对应的 RA MCP 调用坐标。"""
    defs = git_grep(DEF_PAT.format(name=re.escape(name)))
    if not defs:
        sys.exit(f"找不到 {name} 的定义；先用 where.py sym {name}")
    line = defs[0]
    path, lineno, text = line.split(":", 2)
    col = text.find(name)
    if col < 0:
        sys.exit("定义行里找不到符号列，改用 where.py pos")
    print(f"符号 {name} 的首个定义：{path}:{lineno}")
    print(f'ra_rust_analyzer_definition(file_path="{path}", line={int(lineno) - 1}, character={col})')
    print(f'ra_rust_analyzer_references(file_path="{path}", line={int(lineno) - 1}, character={col})')


def cmd_tests(d, crate, keyword=None):
    base = ROOT / "crates" / crate
    if not base.exists():
        sys.exit(f"未知 crate: {crate}")
    pat = re.compile(r"#\[(?:[a-zA-Z_]+::)?test\]\s*(?:async\s+)?fn\s+(\w+)")
    hits = []
    for p in list((base / "src").rglob("*.rs")) + list((base / "tests").glob("*.rs")):
        text = p.read_text(encoding="utf-8", errors="ignore")
        for m in pat.finditer(text):
            name = m.group(1)
            if keyword and keyword not in name and keyword not in str(p):
                continue
            hits.append((p.relative_to(ROOT).as_posix(), name))
    print(f"{crate} 测试 {len(hits)} 个（静态索引，不编译）")
    for f, n in hits[:80]:
        print(f"  {f}: {n}")
    if len(hits) > 80:
        print(f"  ... 其余 {len(hits) - 80} 个，用关键词过滤")


def cmd_impls(d, trait):
    hits = git_grep(rf"impl.*\b{re.escape(trait)}\b.*for\b")
    hits = [h for h in hits if not h.split(":", 2)[2].lstrip().startswith("//")]
    print(f"impl {trait}：{len(hits)} 处")
    for h in hits[:20]:
        print("  " + fmt_hit(h))


def cmd_path(d, args):
    if len(args) < 2:
        sys.exit("用法: where.py path <from-crate> <to-crate>")
    src, dst = args[0], args[1]
    crates = d["crates"]

    def bfs(a, b):
        if a not in crates or b not in crates:
            return None
        prev = {a: None}
        q = [a]
        while q:
            cur = q.pop(0)
            if cur == b:
                path = []
                while cur is not None:
                    path.append(cur)
                    cur = prev[cur]
                return list(reversed(path))
            for nxt in crates.get(cur, {}).get("deps", {}).get("normal", []):
                if nxt not in prev:
                    prev[nxt] = cur
                    q.append(nxt)
        return None

    fwd = bfs(src, dst)
    rev = bfs(dst, src)
    print(f"{src} -> {dst}: {' -> '.join(fwd) if fwd else '无直接依赖路径'}")
    print(f"{dst} -> {src}: {' -> '.join(rev) if rev else '无反向依赖路径'}")


def main():
    if len(sys.argv) < 3:
        print(__doc__.strip())
        return 2
    d = load()
    cmd, arg = sys.argv[1], sys.argv[2]
    if cmd == "sym":
        cmd_sym(d, arg)
    elif cmd == "crate":
        cmd_crate(d, arg)
    elif cmd == "doc":
        cmd_doc(d, arg)
    elif cmd == "impact":
        cmd_impact(d, arg)
    elif cmd == "file":
        cmd_file(d, arg)
    elif cmd == "ra":
        cmd_ra(d, arg)
    elif cmd == "pos":
        if len(sys.argv) < 5:
            print("用法: where.py pos <文件> <行号> <符号>")
            return 2
        cmd_pos(sys.argv[2], int(sys.argv[3]), sys.argv[4])
    elif cmd == "impls":
        cmd_impls(d, arg)
    elif cmd == "path":
        cmd_path(d, sys.argv[2:])
    elif cmd == "tests":
        cmd_tests(d, arg, sys.argv[3] if len(sys.argv) > 3 else None)
    else:
        print(__doc__.strip())
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
