# Development

This guide covers local setup, build profiles, quality checks, debugging, and common change
patterns. For test commands and the conformance runner see [TESTING.md](TESTING.md); for
benchmark methodology see [BENCHMARKING.md](BENCHMARKING.md).

## Prerequisites

- Rust toolchain from `rust-toolchain.toml` (stable, edition 2021, minimum Rust 1.80) with
  `rustfmt` and `clippy`.
- `cargo-nextest` for running tests.
- Python 3 for repository scripts and CI matrix generation.
- `sccache` (the workspace configures `rustc-wrapper = "sccache"`).
- `mold` on x86_64 Linux (the workspace configures `-fuse-ld=mold`); other platforms use the
  default linker.
- A nightly toolchain only if you run the ASan gate described in [TESTING.md](TESTING.md).

Run `bash scripts/setup_dev.sh` once after cloning. It sets `core.hooksPath` to
`scripts/hooks`, adds local excludes, and checks for the expected tools.

## Build and check loop

```bash
cargo build --workspace
cargo nextest run -p <crate>
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
```

Pull requests run the fast checks only. The weekly slow-gate workflow described in
[TESTING.md](TESTING.md#slow-gates) runs the ASan gate and supervised test262 outside the
pull request path.

Use `cargo fmt --all` to apply formatting. Workspace lints deny rustc warnings and
`clippy::all`, and all workspace crates inherit `[lints] workspace = true`. Error enums use
`thiserror` derive at crate boundaries; `anyhow` stays at the process boundaries
(oxide_cli, oxide_engine, oxide_test262). The pre-commit hook enforces that split.

Build parallelism is intentionally bounded:

- `.cargo/config.toml` limits compiler jobs to 8 and enables sccache.
- `.config/nextest.toml` limits test threads to 8.
- The release profile is the fast configuration: `opt-level = 2`, LTO off, and parallel code
  generation. Re-anchoring performance baselines may temporarily use a slower profile, then
  restore the committed values.

The pre-commit hook checks staged Rust changes for formatting, forbidden comment markers and
internal numbering, dependency direction rules, workspace lint inheritance, public docs
coverage, test-matrix freshness, license-policy entries, and lockfile consistency. The
commit-msg hook checks the commit style; see [commit-style.md](commit-style.md). Use
`python3 scripts/local_ci_gate.py --full` before pushing to run the full local CI mirror
with `--locked` build, clippy, and nextest commands; `--base <rev>` limits the cargo steps
to the affected crates.

## Change map

| Change | Start here | Then check |
|---|---|---|
| Parser behavior | `oxide_parser` | `oxide_emit`, `oxide_compiler`, parse tests |
| Parser error or AST shape | `oxide_parser` | `oxide_emit`, `oxide_engine` error flattening |
| IR instruction or operand | `oxide_ir` | `oxide_bytecode`, emit, passes, VM lowering |
| Emitter or scope rules | `oxide_emit` | captures, eval, module tests |
| Optimization pass | `oxide_ir::contract` | pass module, `oxide_compiler` ordering |
| Opcode or bytecode format | `oxide_bytecode` | compiler emit, lowering, VM dispatch |
| Property, value, object layout | `oxide_types` | `oxide_kernel` forges, `oxide_vm` access |
| Register allocation | `oxide_regalloc` | `oxide_ir` limits, call windows, runtime tests |
| GC or runtime state | `oxide_vm` | `oxide_kernel`, native payload boxes, ASan gate |
| Built-in method | `oxide_builtins` | `oxide_runtime_api::VmHost`, bindings |
| CLI command | `oxide_cli` | engine/server docs and integration tests |
| test262 mode | `oxide_test262` | runner tests and protocol transports |

The architecture pages under [architecture/](architecture/README.md) own the detailed
boundaries and invariants. Read the owning module page before changing cross-crate contracts.

## Debugging

- Use `oxide_cli eval --trace` or `run --trace` for per-instruction traces on stderr.
- Use `oxide_cli --profile` to print counter snapshots such as GC statistics, inline-cache
  hits and misses, session heap accounting, and instruction count.
- Use `compile --no-dce` or `compile --no-regalloc` to inspect intermediate behavior and
  isolate compiler-pass regressions.
- Use focused crate tests first, then the supervisor or ASan gate for GC and concurrency
  failures. Avoid full benchmark or full test262 runs while debugging.
- Server logs and lifecycle commands are described in [CLI.md](CLI.md) and [SERVER.md](SERVER.md).

## Build artifact hygiene

`target/` and `target-asan/` are generated and ignored by Git. Do not commit build outputs or
benchmark result directories. `cargo clean` removes all caches and forces a full rebuild; use
it only when necessary. When reclaiming space, remove only old unreferenced hash directories
after confirming no Cargo process is running, and do not delete directories in use by the
current build.

## Documentation changes

- Documentation is English-first; the only maintained Chinese document is
  [README-zh.md](README-zh.md), translated from the root README.
- Update the owning architecture module page when behavior or contracts change, and update
  [architecture/overview.md](architecture/overview.md) when a pipeline step, dependency rule,
  runtime boundary, or failure contract changes.
- Regenerate [architecture/generated/deps.md](architecture/generated/deps.md) from the Cargo
  manifests when workspace dependencies change.
- Run `python3 scripts/check_public_docs.py` to check links, architecture coverage, English
  language rules, and documentation line budgets. CI runs the same check for documentation
  changes and skips the Rust jobs for documentation-only changes.
- Keep examples and commands tested against the current tree, and remove stale statements
  instead of keeping historical notes in living documents.
