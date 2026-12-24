# OxideJS External Benchmark Harness

This directory contains a standalone multi-engine comparison harness. `build.sh` builds
OxideJS and available comparison engines; `run_benchmark.py` measures timing, stress
tests, test262, startup, resources, and stderr noise, then computes a QuickJS-anchored
agent-oriented score.

This harness is separate from `oxide bench` and the engine regression gate. Use
[BENCHMARKING.md](../docs/BENCHMARKING.md) and `oxide bench` for engine development and
baseline comparisons.

## Contents

```text
benchmark/
├── README.md
├── build.sh              # build OxideJS, QuickJS, optional engines, install deps
├── run_benchmark.py      # run timing, stress, test262, startup, resource, noise checks
└── fetch_test262.sh      # download test262 into tests/test262/
```

Resource locations (relative to the repository root):

- `baseline-quickjs/` — QuickJS source; used for the QuickJS baseline engine
- `tests/stress/` — JavaScript stress scripts used for the stress comparison
- `tests/test262/test/` — test262 suite; fetched on first use

## Quick start

```bash
# 1. Place QuickJS source in baseline-quickjs/
git clone https://github.com/bellard/quickjs.git baseline-quickjs
# 2. Build OxideJS, QuickJS, optional engines, and fetch test262 if missing
bash benchmark/build.sh
# Or fetch test262 explicitly (about 500 MB)
bash benchmark/fetch_test262.sh
# 3. Run the comparison harness
python3 benchmark/run_benchmark.py
```

The harness expects `target/release/oxide` and `target/release/test262-runner`.
`run_benchmark.py` also detects optional BOA, JerryScript, V8 (`node`), and Hermes;
other engines' test262 rates are recorded constants, not live runs.

## Outputs

```text
benchmark/results/
├── report.md    # Markdown report
└── data.json    # Raw collected data
```

## Scoring

The score is anchored to QuickJS at 80 points. Formula-based dimensions scale by `0.80`
against QuickJS reference values, with a `0.95` factor applied to QuickJS inputs; four
dimensions use fixed scores.

| Dimension | Max | QuickJS anchor | Logic |
|---|---:|---:|---|
| Latency | 20 | 16 | `round(20 × 0.80 × (QuickJS_ms / 0.95) / Oxide_ms)` |
| Resources | 15 | 12 | `round(15 × 0.80 × (1.5 MB / 0.95) / Oxide_MB)` |
| Isolation | 12 | 11 | fixed score (step limit / VM pool) |
| Cleanliness | 12 | 12 | fixed score (zero stderr for valid code) |
| Syntax coverage | 15 | 12 | `round(15 × 0.80 × Oxide_rate / (99.5% × 0.95))` |
| Error quality | 10 | 9 | fixed score (debuggable error messages) |
| Startup | 10 | 8 | `round(10 × 0.80 × (0.15 ms / 0.95) / Oxide_cold_ms)` |
| Determinism | 6 | 5 | fixed score (run-to-run variance) |
| **Total** | **100** | **80 (nominal)** | QuickJS is the reference anchor |

The script labels QuickJS as the 80-point anchor; the table's fixed constants plus parity values sum to 85.

## Dependencies

`build.sh` detects the package manager and installs missing packages on Debian/Ubuntu,
RHEL/Fedora, Arch, Alpine, and openSUSE:

- `gcc`, `make`, `git`, `python3`, `python3-pip`, `curl`, `pkg-config`, `cmake`, `nodejs`
- OpenSSL development headers when building the optional BOA engine
- Rust toolchain via rustup if `rustc` is missing; Python `psutil` is optional for resource sampling
