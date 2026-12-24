# Testing

OxideJS uses crate-level tests for development, the test262 runner for ECMAScript
conformance, and an ASan gate for memory-safety coverage. Benchmark runs have separate
regression rules described in [BENCHMARKING.md](BENCHMARKING.md).

## Unit and integration tests

The default test runner is nextest:

```bash
cargo nextest run -p oxide_parser
cargo nextest run -p oxide_compiler
cargo nextest run -p oxide_vm
cargo nextest run -p oxide_vm -E 'test(~gc)'
```

Filter syntax matters: put the operator inside the filter expression, for example
`-E 'test(~regex)'`. Each nextest test runs in its own process. A test that passes under
`cargo test` because of shared global state but fails under nextest has a hidden state
dependency; fix the test instead of bypassing nextest.

Test parallelism is capped at 8 in `.config/nextest.toml` to keep memory use predictable.
Keep the configuration in place; avoid raising it globally for a single debugging run.

For the full workspace and CI grouping:

```bash
cargo nextest run --workspace
```

CI runs a generated matrix of crate and test groups. When adding or renaming test files or
test functions, run `python3 scripts/gen_ci_test_jobs.py --check`; the pre-commit hook may
refresh `.github/workflows/ci-test.yml` and ask you to stage it.

## Test organization

- Unit tests live next to their implementation under `crates/<crate>/src/`.
- Integration tests live under `crates/<crate>/tests/`.
- `oxide_emit`, `oxide_compiler`, optimization passes, and `oxide_vm` have broad integration
  suites that build IR or execute compiled programs.
- The test262 corpus is a submodule under `tests/test262/`. The `oxide_test262` crate is a
  binary-only runner; its internals are tested through module tests and the runner modes.
- When adding a regression test, assert the observable contract or invariant, not an internal
  implementation detail. Keep test names stable when CI grouping depends on them.

## test262 conformance

Run a directory or path-filtered subset with the runner binary:

```bash
cargo run -p oxide_test262 -- tests/test262/test/language/expressions/addition
cargo run -p oxide_test262 -- tests/test262/test "literals/string"
```

The runner discovers tests, prepends declared harness sources and strict/async wrappers,
compiles and executes each test through `Engine`, and reports pass, fail, and skip counts.
Step-limit failures are classified as skips unless `--no-skip` is set. See
[architecture/oxide_test262.md](architecture/oxide_test262.md) for modes and internals.

Full and `built-ins/` runs must use supervised mode because individual tests can hang or
allocate without bound:

```bash
OXIDE_TEST262_SUPERVISORS=16 OXIDE_TEST262_WINDOW=3300 \
  cargo run -p oxide_test262 -- --supervise tests/test262/test
```

Supervised mode runs child-process windows with per-test wall timeouts and resumes after a
timeout or crash. Default workers each own an engine; the runner rebuilds its kernel and
engines every `OXIDE_TEST262_KERNEL_BATCH` tests (default 256, clamped to the 512-realm
limit). Do not run a full test262 suite while debugging a single failure; reproduce a small
path first.

Report totals depend on build profile, runner options, and timeout settings. Treat them as
measurements for the tested revision and record the command and environment when publishing a
number. Do not compare debug and release runs without noting the profile difference.

## ASan gate

Memory-safety coverage uses the repository script:

```bash
scripts/asan_gate.sh
```

The gate requires a nightly toolchain, builds with `-Zsanitizer=address` into `target-asan/`,
runs `cargo test --workspace --no-fail-fast`, and disables leak detection because `PermInterner`
and static helper tables retain process-lifetime data by design. It disables sccache and uses
`scripts/asan_rustc_wrapper.sh` so only workspace crates receive sanitizer instrumentation.
Run it for changes to session GC, object allocation, native payload boxes, unsafe pointer
handling, or runtime reset paths.

## CI checks

[ci.yml](../.github/workflows/ci.yml) classifies changed files and runs the matching jobs:

- Docs: `README.md`, `CONTRIBUTING.md`, `docs/**`, other `**/*.md` files, `LICENSE`, and
  `scripts/check_public_docs.py` run `python3 scripts/check_public_docs.py`.
- Format: Rust source changes (`**/*.rs`, `rustfmt.toml`) run `cargo fmt --all -- --check`.
- Rust: changes under `crates/**`, Cargo files, `.cargo/**`, `rust-toolchain.toml`, and
  `third_party/**` run clippy, workspace build, and the generated test matrix.
- Meta: changes under `scripts/` or `.github/`, and Rust source changes under `crates/`,
  run `python3 scripts/gen_ci_test_jobs.py --check`.

Clippy uses `cargo clippy --locked --workspace --all-targets -- -D warnings`, build uses
`cargo build --locked --workspace`, and tests use `cargo nextest run --locked`. A manual
`workflow_dispatch` run executes all of these jobs.

## Troubleshooting

| Symptom | First check |
|---|---|
| Test passes with `cargo test` but fails with nextest | Hidden shared global state; isolate or reset state in the test |
| New test file not present in CI matrix | Run `python3 scripts/gen_ci_test_jobs.py --check` and stage generated workflow changes |
| Single test262 case hangs or crashes | Use `--supervise`, narrow the path filter, and inspect heartbeat/fail logs |
| ASan gate fails with toolchain error | Install nightly and verify `scripts/asan_rustc_wrapper.sh` is executable |
| GC or memory-safety failure | Run focused VM tests, then `scripts/asan_gate.sh`; check native payload edge/drop hooks |
| Formatting or clippy failure in pre-commit | Run `cargo fmt --all` or `cargo clippy --all-targets -- -D warnings` before committing |
