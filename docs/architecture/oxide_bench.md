# oxide_bench — benchmark subsystem

`crates/oxide_bench` implements the benchmark subsystem split out of `oxide_cli`: JavaScript stress benchmarks, delegated Rust benchmarks, leak detection, allocation cost measurement, and baseline regression reporting. See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities

- `run_benchmarks` (`crates/oxide_bench/src/lib.rs`) dispatches `BenchConfig` by mode: `js`, `rust`, or `leak`.
- `js_stress` scans `tests/stress/*.js`, compiles once per file, warms up, then samples metrics across fresh VMs from the pool.
- `rust_bench` delegates to `cargo bench -p oxide_vm`; `leak_detect` contains the fixed regression case and the calibration cases used for leak and allocation checks.
- `baseline` reads and writes `benchmark_baseline.json` and classifies regressions; deterministic metrics have zero tolerance while wall-clock metrics are informational.
- `metrics`, `output`, and `profile` collect, format, and snapshot metrics; `alloc_ab` implements the go/no-go allocation measurement fixture.

## Key entry points

- `BenchConfig`, `run_benchmarks`.
- `MetricCollection`, `Baseline`, `Regression`, `LeakSampler`, `ProfileOutput`.
- `alloc_ab::run_alloc_ab`.

## Contracts and invariants

- The CLI keeps only argument parsing and dispatch; callers construct the `Engine` and pass it in.
- A deterministic regression fails the benchmark with exit code 1; wall-clock differences are printed without changing the exit code.
- Baseline files are reference points, not a live A/B harness; update baselines explicitly with the flag intended for that purpose.
- Verify changes with `cargo nextest run -p oxide_bench` and focused `oxide bench --mode leak` runs when changing leak measurement.
