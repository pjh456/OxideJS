# Benchmarking

OxideJS benchmarks serve two purposes: guarding runtime regressions with deterministic
counters, and measuring wall-clock performance on a fixed machine. The engine benchmark entry
is `oxide bench`; the separate `benchmark/` directory contains external comparison tooling
and is not the regression gate.

## Running benchmarks

```bash
cargo run --release -p oxide_cli -- bench js
cargo run --release -p oxide_cli -- bench js --filter arith_ops
cargo run --release -p oxide_cli -- bench js --warmup 2 --iterations 10
cargo run --release -p oxide_cli -- bench rust
cargo run --release -p oxide_cli -- bench leak
```

- `js` mode runs JavaScript workloads from `tests/stress/*.js`, filtered by case name.
- `rust` mode delegates to Cargo benchmarks in `oxide_vm`.
- `leak` mode runs fixed memory and leak checks, including allocation and pool calibration
  cases.
- `--warmup` defaults to 2 iterations and `--iterations` defaults to 10.
- `--update-baseline` writes the collected metrics to `benchmark_baseline.json`.
- `--sample` enables instruction-cycle sampling at a power-of-two period; `--sample-top`
  controls the histogram size. Sampling is off by default.

The machine-readable baseline is `benchmark_baseline.json`, an array of `MetricCollection`
records keyed by case name. The readable baseline table is generated under
[docs/generated/benchmark-baseline.md](generated/benchmark-baseline.md) and is not meant for
hand editing.

## Metric classes

The benchmark output separates deterministic counters from timing information.

**Deterministic columns** must be identical across runs of the same workload and build
configuration:

- instruction count;
- session heap accounts, including object counts and allocated/retained bytes;
- peak and retained memory accounts;
- GC trigger counts, scanned objects, and freed bytes;
- inline-cache hits and misses.

Baseline comparison uses zero tolerance for these columns in both directions: any change is
a signal to investigate, even when wall time looks better.

**Timing columns** are informational:

- wall time, execution time, compilation time, and GC collection time;
- they vary with machine load and scheduler behavior;
- baseline comparison uses a broad informational tolerance (`0.50`) and does not fail the
  exit code;
- the inline-cache hit-rate metric has a separate small tolerance.

Use the deterministic columns as the primary regression signal. Use wall time only for
performance claims, with the A/B discipline below.

## A/B measurement discipline

For changes that claim a performance improvement:

1. Build and compare two independent worktrees or copies from the same baseline, not a dirty
   tree with `git stash`.
2. Run on the same machine and host conditions. Pin the benchmark to a fixed core, for
   example with `taskset`.
3. Use release builds, warmup 2, and the median of at least three runs.
4. Check deterministic columns first. Any unexpected change is a signal before comparing wall
   time.
5. Treat wall-time differences inside roughly ±5% as noise; isolate and re-run interleaved
   if a result exceeds that band.
6. Run the full benchmark only when re-anchoring the baseline or validating a change that
   affects many workloads. Debug full runs are too slow and misleading; use filtered cases
   for daily work.

`benchmark_baseline.json` is a stale snapshot anchor, not an A/B instrument. A baseline is
valid only with its build profile, machine context, and exact workloads; when any of those
change, re-collect and commit a new baseline separately from the code change or generated
update.

## Benchmark outputs and reports

The `js` mode prints a table with per-case wall, compile, exec, instruction, GC, inline-cache,
and memory-account columns. `--profile` prints counter snapshots aligned with benchmark
output. Keep the following rules when changing benchmark code or output:

- Do not remove or rename deterministic metric fields without updating baseline comparison
  and report generation together.
- Preserve per-case JSON keys when adding fields; old baselines should fail clearly rather
  than silently compare mismatched metrics.
- Keep workload changes separate from engine optimization changes; a new stress case changes
  the baseline and the `tests/stress/` inventory.

## External comparison harness

`benchmark/README.md` documents the separate `benchmark/run_benchmark.py` comparison harness
with QuickJS and agent-oriented scoring. That harness is not used by `cargo test`, the CI
test matrix, or the baseline regression gate. Use [BENCHMARKING.md](BENCHMARKING.md) and
`oxide bench` for engine development decisions.

## Change checklist

- Run the filtered benchmark for the affected workload and compare deterministic columns.
- Run `cargo nextest run -p oxide_vm` when changing dispatch, GC, or inline-cache code.
- Re-run a second interleaved A/B pass for any claimed speedup.
- Update the baseline report under `docs/generated/` with its generation command when
  intentionally re-anchoring.
- Document the machine, profile, warmup, iteration count, and command for any published
  number.
