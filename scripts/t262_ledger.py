#!/usr/bin/env python3
"""聚合 test262 监督跑批的逐测试结果与失败旁路行，产出失败簇、跳过来源与工作清单台账。

用法:
    python3 scripts/t262_ledger.py <跑批目录> --run-log <跑批stdout日志> \
        [--no-skip-dir <目录> ...] [--root tests/test262/test] \
        [--out .w1mer/docs/results/T262_LEDGER.md]

输入约定（跑批目录里放跑批结束后从 /tmp 收集的归档文件）:
    oxide_t262_hb_<父pid>_<窗号>.log / .log.done   sidecar 日志，含 --verbose 逐测试行
    oxide_t262_hb_<父pid>_<窗号>.fails / .fails.done  失败旁路 TSV（下标、类别、subkey、消息）
    oxide_t262_paths_<父pid>.txt                   全量路径清单（下标到路径的映射）
    --run-log 指向父进程 stdout 日志，解析汇总数字与 FAIL 类别表做合计核对。
    --no-skip-dir 可重复，指向 --no-skip 跑批的同式归档目录，用于特性通过率。

输出:
    --out 指定的 Markdown 台账，同目录落三张 TSV（失败簇、跳过来源、工作清单）。
    失败簇键为类别、subkey 与消息签名（去已知前缀后前 80 字符）。
"""

import argparse
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

ROOT_PREFIX = "tests/test262/test/"

# runner.rs 的路径静态门与 discovery.rs 的 pre_existing 白名单固定文案。
STATIC_GATE_REASONS = {
    "unsupported class/eval feature excluded",
    "eval 子族未实现",
    "直接 eval 作用域族未实现",
    "间接 eval 严格/词法冲突族未实现",
    "sloppy 只读静默写未实现（引擎统一抛 TypeError）",
    "eval 不共享调用方作用域（既有 eval 作用域限制）",
    "快照断言 JSON.stringify 空对象，与 Error.prototype.toJSON 规范序列化（name/message）冲突，子模块更新后自然通过",
    "语料负面 oracle 相对 V8 对齐裁定过时：引擎已合法化三常量名顶层词法声明（ES2025 规范 GDI lexNames 臂仍保留受限全局属性检查，属有意偏离；若规范日后变更并更新语料，移除本条目即重新对齐）",
}


def collect(run_dir: Path, stem_suffix: str):
    return sorted(run_dir.glob(f"oxide_t262_hb_*{stem_suffix}"))


def parse_verbose(log_path: Path):
    """解析 sidecar 日志里的逐测试行，返回 (pass, fail, skip) 三个 path 集合。"""
    results = {}
    pat_pass = re.compile(r"^PASS (\S+)$")
    pat_fail = re.compile(r"^FAIL (\S+) \[([^\]]*)\] (.*)$")
    pat_skip = re.compile(r"^SKIP (\S+) \[(.*)\]$")
    with log_path.open(errors="replace") as fh:
        for line in fh:
            line = line.rstrip("\n")
            m = pat_pass.match(line)
            if m:
                results.setdefault(m.group(1), ("PASS", "", ""))
                continue
            m = pat_fail.match(line)
            if m:
                results.setdefault(m.group(1), ("FAIL", m.group(2), m.group(3)))
                continue
            m = pat_skip.match(line)
            if m:
                results.setdefault(m.group(1), ("SKIP", m.group(2), ""))
    return results


def parse_fails(fails_path: Path):
    """解析失败旁路 TSV：下标、类别、subkey、消息；残缺与畸形行跳过。"""
    rows = []
    with fails_path.open(errors="replace") as fh:
        for line in fh:
            parts = line.rstrip("\n").split("\t")
            if len(parts) < 4 or not parts[0].isdigit():
                continue
            rows.append((int(parts[0]), parts[1], parts[2], parts[3]))
    return rows


def parse_summary(run_log: Path):
    """解析父进程汇总块与 FAIL 类别表。"""
    summary = {}
    categories = {}
    in_cats = False
    with run_log.open(errors="replace") as fh:
        for line in fh:
            line = line.rstrip("\n")
            m = re.match(r"^  (total|pass|fail|skip)\s+: (\d+)", line)
            if m:
                summary[m.group(1)] = int(m.group(2))
                continue
            if "--- FAIL categories ---" in line:
                in_cats = True
                continue
            if in_cats:
                m = re.match(r"^ +(\d+)  (.+)$", line)
                if m:
                    categories[m.group(2).strip()] = int(m.group(1))
                elif line.strip() and not line.startswith("      "):
                    in_cats = False
    return summary, categories


def classify_skip(reason: str) -> str:
    if reason.startswith("excluded feature:") or reason == "raw tests excluded" or reason.startswith("CanBlockIsFalse"):
        return "特性门"
    if reason == "no YAML metadata":
        return "无 YAML 元数据"
    if reason == "staging tests excluded":
        return "staging 整窗"
    if reason.startswith("unknown harness:"):
        return "harness 黑名单"
    if reason in STATIC_GATE_REASONS:
        return "路径静态门"
    if reason.startswith("per-test watchdog timeout"):
        return "看门狗超时"
    return "运行时跳过"


def rel_parts(path: str, root: str):
    rel = path[len(root):].lstrip("/") if path.startswith(root) else path
    segs = rel.split("/")
    return "/".join(segs[:2]), rel


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("run_dir", type=Path)
    ap.add_argument("--run-log", type=Path, required=True)
    ap.add_argument("--no-skip-dir", action="append", default=[], type=Path)
    ap.add_argument("--root", default=ROOT_PREFIX.rstrip("/"))
    ap.add_argument("--out", type=Path, default=Path(".w1mer/docs/results/T262_LEDGER.md"))
    args = ap.parse_args()

    logs = collect(args.run_dir, ".log.done") + collect(args.run_dir, ".log")
    fails_files = collect(args.run_dir, ".fails.done") + collect(args.run_dir, ".fails")
    paths_files = sorted(args.run_dir.glob("oxide_t262_paths_*.txt"))
    if not logs:
        sys.exit(f"跑批目录 {args.run_dir} 没有 sidecar 日志（.log / .log.done）")

    paths = []
    if paths_files:
        paths = paths_files[0].read_text(errors="replace").splitlines()

    verbose = {}
    for log in logs:
        for path, outcome in parse_verbose(log).items():
            verbose.setdefault(path, outcome)
    npass = sum(1 for o in verbose.values() if o[0] == "PASS")
    nfail = sum(1 for o in verbose.values() if o[0] == "FAIL")
    nskip = sum(1 for o in verbose.values() if o[0] == "SKIP")

    summary, categories = parse_summary(args.run_log)
    sup_total = summary.get("total", npass + nfail + nskip)
    sup_skip = summary.get("skip", nskip)
    sup_fail = summary.get("fail", nfail)
    parent_skip = sup_skip - nskip

    # 失败簇：旁路 TSV 按下标映射路径，簇键为类别、subkey 与消息签名（去已知前缀后前 80 字符）。
    fails = []
    for f in fails_files:
        fails.extend(parse_fails(f))
    clusters = defaultdict(list)
    for idx, cat, subkey, msg in fails:
        body = msg
        for prefix in ("vm error: ", "compile error: ", "parse error: "):
            if body.startswith(prefix):
                body = body[len(prefix):]
                break
        sig = body[:80]
        clusters[(cat, subkey, sig)].append((idx, msg))
    cluster_rows = []
    for (cat, subkey, sig), items in clusters.items():
        sample = ""
        if paths and items[0][0] < len(paths):
            sample = paths[items[0][0]]
        cluster_rows.append((len(items), cat, subkey, sig, sample))
    cluster_rows.sort(key=lambda r: (-r[0], r[1], r[2], r[3]))

    # 合计一致性：类别表合计、失败旁路行数与失败簇合计必须相等，
    # 不一致时打印各值并非零退出，不静默产出错位台账。
    cat_total = sum(categories.values())
    cluster_total = sum(count for count, _cat, _subkey, _sig, _sample in cluster_rows)
    if cat_total != len(fails) or cluster_total != len(fails):
        sys.exit(f"合计不一致：类别表合计 {cat_total}，失败旁路行数 {len(fails)}，失败簇合计 {cluster_total}")

    # 跳过来源：逐测试 SKIP 行按原因分桶，桶内再按原因计数。
    skip_bucket = Counter()
    skip_reason = Counter()
    for path, (outcome, reason, _msg) in verbose.items():
        if outcome != "SKIP":
            continue
        bucket = classify_skip(reason)
        skip_bucket[bucket] += 1
        skip_reason[(bucket, reason)] += 1
    if parent_skip > 0:
        skip_bucket["监督端超时/崩溃（无逐测试行）"] = parent_skip

    # 目录分组：路径前两段聚合失败数。
    dir_fail = Counter()
    for path, (outcome, _cat, _msg) in verbose.items():
        if outcome == "FAIL":
            dir_fail[rel_parts(path, args.root)[0]] += 1

    # 特性通过率：--no-skip 跑批限定在主跑被特性门跳过的路径上。
    nskip_results = {}
    for d in args.no_skip_dir:
        for log in collect(d, ".log.done") + collect(d, ".log"):
            for path, outcome in parse_verbose(log).items():
                nskip_results.setdefault(path, outcome)
    feature_families = defaultdict(list)
    for path, (outcome, reason, _msg) in verbose.items():
        if outcome == "SKIP" and classify_skip(reason) == "特性门":
            feature_families[reason].append(path)
    feature_rows = []
    for reason, skipped in sorted(feature_families.items(), key=lambda kv: -len(kv[1])):
        p = f = 0
        for path in skipped:
            outcome = nskip_results.get(path)
            if outcome is None:
                continue
            if outcome[0] == "PASS":
                p += 1
            elif outcome[0] == "FAIL":
                f += 1
        ran = p + f
        rate = f"{p / ran * 100:.0f}%" if ran else "未测"
        feature_rows.append((reason.replace("excluded feature: ", ""), len(skipped), p, f, rate))

    out_dir = args.out.parent
    out_dir.mkdir(parents=True, exist_ok=True)
    write_tsv(out_dir / "t262_fail_clusters.tsv", cluster_rows, paths)
    write_tsv(out_dir / "t262_skip_sources.tsv", sorted(skip_reason.items(), key=lambda kv: (-kv[1], kv[0])))
    write_tsv(out_dir / "t262_worklist.tsv", cluster_rows, paths, rank=True)

    lines = []
    lines.append("# test262 失败与跳过记录")
    lines.append("")
    lines.append(f"跑批目录 `{args.run_dir}`，sidecar 日志 {len(logs)} 份，失败旁路 {len(fails_files)} 份。")
    lines.append("")
    lines.append("## 汇总")
    lines.append("")
    lines.append("| 指标 | 监督端汇总 | 逐测试行 |")
    lines.append("|---|---:|---:|")
    lines.append(f"| total | {sup_total} | {npass + nfail + nskip} |")
    lines.append(f"| pass | {summary.get('pass', '?')} | {npass} |")
    lines.append(f"| fail | {sup_fail} | {nfail} |")
    lines.append(f"| skip | {sup_skip} | {nskip} |")
    lines.append("")
    lines.append(f"逐测试行与监督端汇总的差即监督端超时/崩溃计 skip：{parent_skip} 个。")
    lines.append("")
    lines.append("## 失败簇")
    lines.append("")
    lines.append(f"失败旁路共 {len(fails)} 行，聚成 {len(cluster_rows)} 个簇。簇键是类别、subkey 与消息签名（去已知前缀后前 80 字符）。")
    lines.append("")
    lines.append("| 数量 | 类别 | subkey | 消息签名 | 样例路径 |")
    lines.append("|---:|---|---|---|---|")
    for count, cat, subkey, first, sample in cluster_rows[:30]:
        lines.append(f"| {count} | {cat} | {subkey or '-'} | {first} | {sample} |")
    lines.append("")
    lines.append(f"完整 {len(cluster_rows)} 簇见同目录 `t262_fail_clusters.tsv`。")
    lines.append("")
    lines.append("## 跳过来源")
    lines.append("")
    lines.append("| 来源 | 数量 |")
    lines.append("|---|---:|")
    for bucket, count in skip_bucket.most_common():
        lines.append(f"| {bucket} | {count} |")
    lines.append("")
    lines.append("桶内原因明细见 `t262_skip_sources.tsv`。")
    lines.append("")
    lines.append("## 目录分组（失败数前两段路径）")
    lines.append("")
    lines.append("| 目录 | 失败数 |")
    lines.append("|---|---:|")
    for d, count in dir_fail.most_common(20):
        lines.append(f"| {d} | {count} |")
    lines.append("")
    lines.append("## 工作清单（按失败簇数量降序）")
    lines.append("")
    lines.append("| 序 | 簇 | 数量 | 样例路径 |")
    lines.append("|---:|---|---:|---|")
    for i, (count, cat, subkey, first, sample) in enumerate(cluster_rows[:25], 1):
        label = f"{cat}" + (f"/{subkey}" if subkey else "") + (f"：{first}" if first else "")
        lines.append(f"| {i} | {label} | {count} | {sample} |")
    lines.append("")
    if feature_rows:
        lines.append("## 特性门解除排除实测（--no-skip 模式，不能与默认模式混比）")
        lines.append("")
        lines.append("| 特性 | 主跑跳过 | 解除排除后过 | 解除排除后败 | 通过率 |")
        lines.append("|---|---:|---:|---:|---:|")
        for name, skipped, p, f, rate in feature_rows:
            lines.append(f"| {name} | {skipped} | {p} | {f} | {rate} |")
        lines.append("")
    args.out.write_text("\n".join(lines) + "\n")
    print(f"写入 {args.out}")
    print(f"汇总 total={sup_total} pass={summary.get('pass')} fail={sup_fail} skip={sup_skip}；"
          f"逐测试行 pass={npass} fail={nfail} skip={nskip}；失败簇 {len(cluster_rows)} 个合计 {len(fails)}")


def write_tsv(path: Path, rows, paths=None, rank=False):
    with path.open("w") as fh:
        if rank:
            fh.write("rank\tcount\tcategory\tsubkey\tmsg_first\tsample_path\n")
            for i, (count, cat, subkey, first, sample) in enumerate(rows, 1):
                fh.write(f"{i}\t{count}\t{cat}\t{subkey}\t{first}\t{sample}\n")
        elif rows and isinstance(rows[0], tuple) and len(rows[0]) == 2 and isinstance(rows[0][0], tuple):
            fh.write("bucket\treason\tcount\n")
            for (bucket, reason), count in rows:
                fh.write(f"{bucket}\t{reason}\t{count}\n")
        else:
            fh.write("count\tcategory\tsubkey\tmsg_first\tsample_path\n")
            for count, cat, subkey, first, sample in rows:
                fh.write(f"{count}\t{cat}\t{subkey}\t{first}\t{sample}\n")


if __name__ == "__main__":
    main()
