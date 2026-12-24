use crate::bench::metrics::MetricCollection;

/// 把结果序列化为美观 JSON 字符串。
pub fn format_json(results: &[MetricCollection]) -> String {
    serde_json::to_string_pretty(results).unwrap_or_else(|e| format!("{{\"error\": \"{}\"}}", e))
}

/// 内存基准用例（`mem_*` 前缀）的留存形态说明，随表格尾部输出。
const MEMORY_BENCH_NOTES: &str = "\nMemory benchmark cases (mem_*):\n
  mem_object_graph        Large object retention: 15-level full binary tree, 32767 nodes retained in the session heap
  mem_string_accum        String accumulation: 40000 distinct strings retained in an array (interner pressure)
  mem_closure_chain       Closure/upvalue chain: 10000 nested closures each capturing the previous closure and payload
  mem_array_grow          Array growth/shrink: grow to 200000 elements then truncate to 1000 (accounted by Vec capacity)
  mem_cross_call_retain   Cross-call retention: global store accumulates 30000 records over 30000 calls
  mem_map_retain          Native-box edges: Map holds 20000 string keys and object values
  mem_set_retain          Native-box edges: Set holds 20000 objects, each with a payload string
  mem_string_rope         Rope chain retention: repeated binary concatenation builds a deep Cons chain (logical length accounting)

Accounting: Peak B and Ret B are session-heap accounts (object headers, heap data, live strings). BigInt is excluded
from this account and reported separately by the single-run allocation formula. Epoch-arena temporary retention is
excluded from byte accounting and its quantity column stays zero. Peak B is the high-water session-heap account sampled
at top-level instruction boundaries; transient intra-instruction and epoch high-water marks are excluded. Ret B is the
true live set after workload promotion and a full GC, including at most one internal engine copy: when the escape
barrier keeps the epoch original and top-level registers are not rewritten, promotion may clone one extra copy
(see the object_graph retention anchor test).
";

/// A/B 判据口径说明，随表格尾部输出。
const BENCH_JUDGMENT_NOTES: &str = "\nA/B criteria:\n
  Primary (regression gate): deterministic columns (instruction count, session/peak/retained memory accounts,
  GC counts, inline-cache counts) must match byte-for-byte with zero tolerance in both directions; only these
  columns determine baseline exit code 1.
  Secondary (wall time): wall/exec/compile/gc_collection columns use a +/-5% band (fixed core, warmup 2, median
  of three runs); baseline comparison uses an informational 0.50 tolerance and does not affect the exit code.
  The baseline file is a stale anchor (one quiet-tree snapshot), not an A/B instrument; A/B compares interleaved
  runs on the same machine and host.
";

/// 把结果格式化为对齐的文本表格（供终端打印）。
///
/// `Sess B`/`Peak B`/`Ret B` 为 session 堆账目（字节）：执行期累计 / 峰值高水位 /
/// workload 后强制 GC 的存活留存。
pub fn format_text_table(results: &[MetricCollection]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{:<35} {:>10} {:>10} {:>10} {:>12} {:>8} {:>8} {:>10} {:>10} {:>10} {:>10}\n",
        "Test Name",
        "Wall(ms)",
        "Comp(ms)",
        "Exec(ms)",
        "Instrs",
        "GC Ct",
        "IC Rate",
        "Sess Objs",
        "Sess B",
        "Peak B",
        "Ret B",
    ));
    out.push_str(&"-".repeat(150));
    out.push('\n');

    for m in results {
        out.push_str(&format!(
            "{:<35} {:>10.2} {:>10.3} {:>10.3} {:>12} {:>8} {:>7.1}% {:>10} {:>10} {:>10} {:>10}",
            truncate(&m.test_name, 35),
            m.wall_time_us as f64 / 1000.0,
            m.compile_time_us as f64 / 1000.0,
            m.exec_time_us as f64 / 1000.0,
            m.instruction_count,
            m.gc_trigger_count,
            m.ic_hit_rate * 100.0,
            m.session_objects,
            m.session_bytes,
            m.peak_bytes,
            m.retained_bytes,
        ));
        out.push('\n');
    }
    out.push_str(MEMORY_BENCH_NOTES);
    out.push_str(BENCH_JUDGMENT_NOTES);
    out
}

fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        s
    } else {
        &s[..max]
    }
}
