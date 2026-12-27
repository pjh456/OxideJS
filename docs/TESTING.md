# Testing

OxideJS uses crate-level tests, the test262 runner, and an ASan gate.

Benchmark runs have separate rules in [BENCHMARKING.md](BENCHMARKING.md).

## Unit and integration tests

The default test runner is nextest:

```bash
cargo nextest run -p oxide_parser
cargo nextest run -p oxide_compiler
cargo nextest run -p oxide_vm
cargo nextest run -p oxide_vm -E 'test(~gc)'
```

Filter syntax matters: put the operator inside the filter expression.

Use `-E 'test(~regex)'`.

Each nextest test runs in its own process.

A test that passes under `cargo test` but fails under nextest hides a state dependency.

Fix the test instead of bypassing nextest.

The default profile caps test parallelism at 8 in `.config/nextest.toml`.

The cap keeps memory use predictable.

Keep the setting in place.

Avoid raising it globally for a single debugging run.

CI uses a separate `ci` profile described under [CI checks](#ci-checks).

For the full workspace and CI grouping:

```bash
cargo nextest run --workspace
```

CI builds the test matrix at run time.

The `matrix` job in `ci-test.yml` runs `python3 scripts/gen_ci_test_jobs.py --json`.

The test jobs consume the groups through `fromJSON`.

Adding or renaming test files needs no committed workflow update.

Run `python3 scripts/gen_ci_test_jobs.py --validate` to check coverage.

It checks that every test target file and `mod` submodule exists.

It checks that the groups cover all tests.

## Test organization

- Unit tests live next to their implementation under `crates/<crate>/src/`.
- Integration tests live under `crates/<crate>/tests/`.
- `oxide_emit`, `oxide_compiler`, optimization passes, and `oxide_vm` have broad integration suites.
- Those suites build IR or execute compiled programs.
- In `oxide_vm`, an integration target is a suite, a `tests/<suite>/` directory, or a flat file.
- A suite directory has a `main.rs` that declares `mod` entries for its test files.
- `crates/oxide_vm/tests/support/` holds shared helper modules.
- Suites include them with `#[path = "../support/mod.rs"]`.
- `oxide_vm`'s `vm_runtime_suite` carries `shared_kernel_concurrency_tests`.
  - They drive one shared `KernelCore` from several threads.
  - They assert the shared permanent structures neither deadlock nor corrupt.
  - Coverage: concurrent VM runs through the pool, and concurrent compilation.
  - Coverage: first-insert interning of identical and of unique strings.
  - Coverage: `lookup_id` racing the interner slow path.
  - Coverage: session isolation, panic discard, and pool lifecycle.
  - Run them with `cargo nextest run -p oxide_vm -E 'test(~shared_kernel)'`.
  - The interner and `lookup_id` take the hash shard first and copy candidate ids out.
  - They drop the shard reference before taking the `entries` lock.
  - A slow-path intern holds `entries` for write and waits on a shard write.
  - That order keeps it from forming an AB-BA cycle with a reader.
- The tests that moved out of `oxide_builtins` joined a suite or stayed standalone.
- `array_hole_semantics`, `date_ctor_vs_utc`, `date_local_dst_gap`, and `builtins_json` are standalone.
- The two date tests mutate the process timezone and must stay standalone.
- `crates/oxide_builtins/tests/` is now empty.
- Its direct API tests live in `oxide_types` and `oxide_runtime_api`.
- The test262 corpus is a submodule under `tests/test262/`.
- The `oxide_test262` crate is a binary-only runner.
- Its internals are tested through module tests and the runner modes.
- When adding a regression test, assert the observable contract or invariant.
- Do not assert an internal implementation detail.
- Keep test names stable when CI grouping depends on them.

## test262 conformance

Run a directory or path-filtered subset with the runner binary:

```bash
cargo run -p oxide_test262 -- tests/test262/test/language/expressions/addition
cargo run -p oxide_test262 -- tests/test262/test "literals/string"
```

The runner discovers tests and prepends declared harness sources.

It adds strict/async wrappers, compiles, and executes each test through `Engine`.

It reports pass, fail, and skip counts.

Step-limit failures are classified as skips unless `--no-skip` is set.

See [oxide_test262.md](architecture/oxide_test262.md) for modes and internals.

Full and `built-ins/` runs must use supervised mode.

Individual tests can hang or allocate without bound:

```bash
OXIDE_TEST262_SUPERVISORS=16 OXIDE_TEST262_WINDOW=3300 \
  cargo run -p oxide_test262 -- --supervise tests/test262/test
```

Supervised mode runs child-process windows with per-test wall timeouts.

It resumes after a timeout or crash.

Default workers each own an engine.

The runner rebuilds its kernel and engines every `OXIDE_TEST262_KERNEL_BATCH` tests.

The default batch is 256, clamped to the 512-realm limit.

Do not run a full test262 suite while debugging a single failure.

Reproduce a small path first.

Report totals depend on build profile, runner options, and timeout settings.

Treat them as measurements for the tested revision.

Record the command and environment when publishing a number.

Do not compare debug and release runs without noting the profile difference.

## ASan gate

Memory-safety coverage uses the repository script:

```bash
scripts/asan_gate.sh
```

The gate requires a nightly toolchain.

It builds with `-Zsanitizer=address` into `target-asan/`.

It runs `cargo test --workspace --no-fail-fast`.

It disables leak detection.

`PermInterner` and static helper tables retain process-lifetime data by design.

It disables sccache.

It uses `scripts/asan_rustc_wrapper.sh` so only workspace crates get instrumentation.

Run it for changes to:

- session GC,
- object allocation,
- native payload boxes,
- unsafe pointer handling,
- runtime reset paths.

## CI checks

[ci.yml](../.github/workflows/ci.yml) classifies changed files and runs jobs.

- Docs: `README.md`, `CONTRIBUTING.md`, `Cargo.toml`, `crates/*/Cargo.toml`, `docs/**`, other `**/*.md` files, `LICENSE`, and `scripts/check_public_docs.py`.
- Docs run `scripts/check_public_docs.py`.
- Format: Rust source changes (`**/*.rs`, `rustfmt.toml`) run `cargo fmt --all -- --check`.
- Deny: dependency changes (`Cargo.toml`, `Cargo.lock`, `crates/*/Cargo.toml`, and `deny.toml`).
- Deny runs `scripts/check_deny_policy.py` for static workspace license coverage, then `cargo deny --locked check licenses bans sources` on a pinned cargo-deny 0.22.3.
- The blocking job checks licenses, bans, and sources only.
- `cargo deny check advisories` still reports known dependency advisory debt outside that gate.
- Run the full `cargo deny check` locally to inspect all checks.
- Rust: changes under `crates/**`, Cargo files, `.cargo/**`, `.config/**`, `rust-toolchain.toml`, `third_party/**`, and Rust source files.
- Rust runs clippy, build, and tests.
- On pull requests the `changes` job runs [`scripts/ci_changed_crates.py`](../scripts/ci_changed_crates.py).
- It narrows clippy, build, and tests to affected workspace crates.
- Main pushes and `workflow_dispatch` run the full workspace.
- Meta: changes under `scripts/` or `.github/`, and Rust source changes under `crates/`.
- Meta runs `python3 scripts/gen_ci_test_jobs.py --validate`.

Affected scope follows reverse dependencies across `[dependencies]`, `[dev-dependencies]`, and `[build-dependencies]`.

It includes workspace-inherited path dependencies.

It includes dependencies named after a workspace package.

A pull request falls back to the full workspace matrix when any condition holds:

- A workspace-level file changes: `Cargo.toml`, `Cargo.lock`, `.cargo/**`, `rust-toolchain.toml`, `.config/**`, `third_party/**`, or `tests/test262`.
- A Rust file or Cargo manifest cannot be mapped to a workspace crate.
- No changed file maps to an affected crate.
- `oxide_vm` is affected, or more than 8 crates are affected.

The full path keeps the workspace commands.

Clippy uses `cargo clippy --locked --workspace --all-targets -- -D warnings`.

Build uses `cargo build --locked --workspace`.

Tests run the run-time generated `ci-test.yml` matrix with `cargo nextest run --locked --profile ci`.

The affected path runs the same clippy and nextest flags with `-p` arguments.

It uploads a JUnit artifact named `junit-ubuntu-latest-affected`.

A manual `workflow_dispatch` run executes all of these jobs.

Run `python3 scripts/local_ci_gate.py --full` locally to mirror the full push-to-main path
with `--locked` cargo commands. Use `--base <rev>` to limit the cargo checks to crates
affected since a revision.

### CI test profile

The `ci` profile sets `test-threads = "num-cpus"`.

Each 4-vCPU GitHub runner runs four tests at a time.

That avoids oversubscribing with the local default of 8.

`slow-timeout = { period = "60s", terminate-after = 2 }` marks a test slow after 60 seconds.

It terminates the test after two periods (120 seconds).

A hung test fails the run instead of waiting for the 40-minute job timeout.

`fail-fast = false` keeps the rest of the group running, so one run reports every failure.

Eight heavy `oxide_vm` test binaries belong to the `heavy-vm` test group.

The group sets `max-threads = 2`.

The heavy binaries are:

- `gc_stress_tests`
- `gc_runtime_tests`
- `write_barrier_identity_tests`
- `mem_tests`
- `string_rope_tests`
- `generator_gc_tests`
- `object_graph_retention_tests`
- `match_all_native_leak_tests`

The cap keeps heavy tests at two-way parallelism on the 4-vCPU CI runner.

They no longer serialize the slowest shard.

The cap still limits how many heavy processes compete for memory.

The override exists only under `profile.ci.overrides`.

The default profile and local runs are unaffected.

The Test step passes `--profile ci --failure-output immediate-final --status-level fail`.

Failed test output prints when a test finishes and again in the final summary.

Nextest writes a JUnit report to `target/nextest/ci/junit.xml`.

The workflow uploads it as an artifact named with the runner OS and test group.

It uploads the artifact even when the run fails.

## Slow gates

Slow checks run in [slow.yml](../.github/workflows/slow.yml), not the PR path.

The workflow runs weekly on Sunday at 03:00 UTC.

It can be started manually with `workflow_dispatch`:

- ASan: installs nightly, strips the mold linker flag, and runs `scripts/asan_gate.sh`.
- test262: uses `setup-tools` to install sccache and strip the mold linker flag.
  - It builds the release runner and runs it with `--supervise`.
  - The `test262_mode` input selects the suite.
  - `smoke` is the default and the weekly schedule uses it.
  - `smoke` runs `tests/test262/test/language/literals/numeric` with 4 supervisors.
  - `full` runs `tests/test262/test` with 16 supervisors.
  - Both set `OXIDE_TEST262_WINDOW=3300`.
  - Smoke is a blocking gate.
  - Full runs as a non-blocking report.
  - The full-suite baseline has 2,062 known failures.
  - See [generated/test262-report.md](generated/test262-report.md).

These jobs never run on pull requests or pushes.

Run the local commands in the sections above when a change needs the full check.

## Troubleshooting

| Symptom | First check |
|---|---|
| Test passes with `cargo test` but fails with nextest | Hidden shared global state; isolate or reset state in the test |
| New test file not present in CI matrix | The matrix is generated at run time; run `python3 scripts/gen_ci_test_jobs.py --validate` to check coverage |
| Matrix job fails | The generator exited non-zero. Run `python3 scripts/gen_ci_test_jobs.py --json` locally; it reports missing target files or unresolvable `mod` submodules |
| Single test262 case hangs or crashes | Use `--supervise`, narrow the path filter, and inspect heartbeat/fail logs |
| ASan gate fails with toolchain error | Install nightly and verify `scripts/asan_rustc_wrapper.sh` is executable |
| GC or memory-safety failure | Run focused VM tests, then `scripts/asan_gate.sh`; check native payload edge/drop hooks |
| Formatting or clippy failure in pre-commit | Run `cargo fmt --all` or `cargo clippy --all-targets -- -D warnings` before committing |