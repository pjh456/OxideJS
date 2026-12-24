# Onboarding

OxideJS is a Rust workspace that implements a JavaScript engine: an oxc-based parser, an
AST-to-IR compiler, a register-based bytecode VM, a shared runtime kernel, native built-in
objects, a CLI with a persistent server, and a test262 conformance runner. This page gives a
new contributor a short path into the repository. It does not replace the architecture or
workflow guides.

## Read first

1. [README.md](../README.md): what the project is, how to build it, and the top-level CLI.
2. [GLOSSARY.md](GLOSSARY.md): shared terms such as `IRFunction`, `CompiledModule`,
   `KernelCore`, `KernelSession`, inline cache (IC), session GC, and `VmPool`.
3. [architecture/README.md](architecture/README.md): the architecture reading order and the
   21 crate index. Start with [architecture/overview.md](architecture/overview.md), then read
   module pages for the crates you will touch.
4. [DEVELOPMENT.md](DEVELOPMENT.md): setup, build, debug, and code-quality workflow.
5. [TESTING.md](TESTING.md) and [BENCHMARKING.md](BENCHMARKING.md): verification commands and
   performance methodology.
6. [CONTRIBUTING.md](../CONTRIBUTING.md) and [commit-style.md](commit-style.md): contribution
   process and commit message rules.

## First hour

Run the repository setup script once after cloning:

```bash
bash scripts/setup_dev.sh
```

It points Git hooks at `scripts/hooks/`, checks the Rust toolchain, `cargo-nextest`, Python,
and optional local tools, and prints installation hints for missing items.

Then run the baseline checks:

```bash
cargo build --workspace
cargo nextest run -p oxide_types
cargo nextest run -p oxide_parser
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
```

For a first end-to-end run, try the CLI:

```bash
cargo run --release -p oxide_cli -- eval "1 + 2"
cargo run --release -p oxide_cli -- run tests/stress/arith_ops.js
cargo run --release -p oxide_cli -- compile -e "1 + 2"
```

## Repository map

```text
crates/       21 Rust crates: parser, compiler passes, runtime, built-ins, entry points
docs/         user and contributor documentation; docs/architecture holds module pages
tests/        tests/stress benchmark workloads and the test262 corpus submodule
benchmark/    external comparison harness and benchmark scripts
scripts/      repository setup, checks, hooks, and maintenance helpers
third_party/  patched regex engine source and timezone data
```

The compilation path runs from `oxide_parser` through `oxide_emit` and the optimization
passes to `oxide_vm`; `oxide_engine` binds compile-and-run services, and `oxide_cli` and
`oxide_test262` are the two binary entry points. Use [architecture/overview.md](architecture/overview.md)
for the crate dependency rules and the full data-flow diagram.

## Working conventions

- English is the documentation language. The only maintained Chinese page is
  [README-zh.md](README-zh.md), a translation of the root README.
- Cite code by crate, file, and symbol; avoid line numbers and internal task identifiers in
  public documentation.
- Keep changes focused. If a change crosses crate boundaries or changes an invariant, update
  the owning module page and, when needed, the architecture overview.
- Run formatting, clippy, and the relevant crate tests before sending a change. See
  [DEVELOPMENT.md](DEVELOPMENT.md) for local checks and [CONTRIBUTING.md](../CONTRIBUTING.md)
  for integration rules.
- Do not bypass nextest with `cargo test` when diagnosing a failure; nextest isolates tests
  and exposes hidden shared-state dependencies.
- Benchmark results are not a substitute for correctness tests; use
  [BENCHMARKING.md](BENCHMARKING.md) for A/B and baseline rules.

## Getting oriented in the code

- To find a symbol, read the owning crate module page first, then its entry file under
  `crates/<crate>/src/`.
- To change an opcode, start at `oxide_bytecode` and follow the compiler and VM references in
  its module page.
- To change a runtime operation, trace from `oxide_engine::Engine` into `oxide_compiler` or
  `oxide_vm`, then check the module page for ownership and reset rules.
- To add a built-in, start at `oxide_builtins` and check the `VmHost` boundary in
  `oxide_runtime_api` before touching the VM.
- To investigate a test262 failure, read [TESTING.md](TESTING.md), reproduce with a path
  filter, and use supervised mode for crash or timeout cases.
