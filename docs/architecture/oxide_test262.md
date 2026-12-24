# oxide_test262 — test262 conformance runner

`crates/oxide_test262` (layer 7; normal dependencies: `oxide_bytecode`, `oxide_compiler`, `oxide_emit`, `oxide_engine`, `oxide_kernel`, `oxide_log`, `oxide_net`, `oxide_parser`, `oxide_types`, `oxide_vm`)

## Responsibilities and boundaries

- Builds the `test262-runner` binary (a binary-only crate); it discovers test262 files,
  prepares harness prefixes, compiles and executes each test through `Engine`, and classifies
  results as pass, fail, or skip.
- Supports serial execution, parallel worker windows, supervised child-process windows,
  remote shard supervision, crash-isolated safe mode, and chunked child execution.
- Provides failure categorization, aggregate statistics, grouped failure reports, heartbeat
  files, failure logs, last-program-counter snapshots, and window transport abstractions.
- Provides a loopback TCP/Unix frame protocol between supervisors and remote workers.
- Does not implement ECMAScript behavior or compatibility fixes; it reports the behavior of
  the engine under test. It also does not own the repository-level compatibility promise,
  which lives in the compatibility documentation.

## Key entry points and types

- `main.rs`: binary entry, command-line and environment parsing, mode dispatch, worker
  orchestration, and summary output.
- `config::RunConfig`: root and path filter, run modes (`--supervise`, `--worker`,
  `--remote-supervise`, `--safe`), `--no-skip`, `--no-regalloc`, `--verbose`,
  `--no-fail-list`, and endpoint normalization for remote supervision.
- `discovery`: recursively finds and deterministically orders `.js` tests, applies the
  path filter, and checks skip gates.
- `harness::HarnessSources`: embedded test262 harness sources, per-test `includes` assembly,
  strict/async wrappers, and cached harness prefix artifacts per worker.
- `judge::TestOutcome` and `judge::TestResult`: pass/fail/skip classification including
  negative test expectations, `$DONOTEVALUATE`, async completion, and step-limit handling.
- `stats::RunStats` and `report`: aggregate counts, fail categories and subkeys, bounded fail
  records, verbose lines, fail lists, directory groupings, and log escaping.
- `window_transport::WindowTransport`, `LocalFileWindowTransport`, `TcpWindowTransport`, and
  `shard_protocol`: supervisor/worker window assignment, heartbeats, failure merging, last-pc
  scenes, and frame encoding with bounded frame size.
- `supervise`, `safe_supervise`, `worker`, and `chunked`: execution strategies for windows,
  crash isolation, remote workers, and child chunks; `heartbeat` handles liveness files.
- `runner::Test262ModuleLoader`: module-source loader for test262 module tests, resolving
  relative imports from the suite tree.

## Internal data flow

1. `main` parses `RunConfig`, initializes logging from `OXIDE_TEST262_LOG_LEVEL`/`OXIDE_LOG_FILE`,
   discovers and filters test paths, and selects an execution mode.
2. In the default worker path, the discovered range is split into contiguous windows across
   worker threads. Each worker builds its own `Engine` because VM/kernel/session state is not
   `Send`, and executes its window sequentially. Workers rebuild their kernel/engine every
   `OXIDE_TEST262_KERNEL_BATCH` tests (default 256, clamped to the 512-realm limit).
3. For each test, the runner assembles harness source and test source, applies strict or async
   wrappers, parses/compiles through the engine (script or module loader), executes, and feeds
   the outcome to `judge`. Engine configuration uses minimal pool settings, a 50,000,000-step
   limit, depth limit 256, and one VM per engine.
4. Supervised mode cuts the range into `OXIDE_TEST262_WINDOW` windows and runs up to
   `OXIDE_TEST262_SUPERVISORS` child workers. Each child writes heartbeats, failure lines, and
   last-pc scenes; the supervisor enforces per-test wall timeouts, kills a stuck worker, and
   resumes after the offending test. `LocalFileWindowTransport` handles the file protocol.
5. Remote supervision binds a loopback TCP endpoint and assigns one connection per window;
   `TcpWindowTransport` exchanges NDJSON frames with `--worker` processes, authenticating
   with the sidecar token and carrying heartbeats, failure events, scenes, and done events.
   Safe mode uses a Unix socket variant for crash-isolated worker processes.
6. The runner aggregates results into `RunStats`, prints pass/fail/skip totals and
   compatibility percentages, and emits failure categories, sample fail lists, and directory
   or subkey groupings. `--verbose` adds per-test lines; `--no-fail-list` suppresses the fail
   list while keeping aggregates.
7. `--version` reports the injected git short hash from `build.rs`. Chunk mode spawns child
   processes for fixed chunks and parses each child's summary line `pass   : N` to aggregate
   totals.

## Contracts and invariants

- **Worker isolation.** Each worker engine owns its own `KernelCore`, pool, and VM because
  runtime state is thread-affine and not `Send`. Kernel batching must stay at or below the
  512-realm limit; the environment override is clamped to `MAX_KERNEL_BATCH`.
- **Deterministic discovery.** Test paths are discovered and ordered deterministically, and
  path filters are applied consistently across direct, supervised, and remote modes.
- **Outcome classification.** Pass, fail, and skip are derived from metadata, execution
  result, and engine limits. Step-limit failures are treated as skips unless `--no-skip` is
  set; negative tests expect the recorded failure behavior; async tests wait for completion.
- **Harness fidelity.** Each test receives its declared harness includes plus strict/async
  wrappers; harness prefixes are cached per worker but must remain equivalent to per-test
  assembly.
- **Timeout and crash recovery.** Supervised windows require per-test timeout enforcement;
  a killed or crashed worker is recovered from its window offset using heartbeats and failure
  files without losing earlier results beyond the offending test.
- **Protocol bounds.** Supervisor/worker frames are length-bounded and authenticated in
  remote mode; malformed frames return protocol errors instead of panicking. Remote
  endpoints are restricted to loopback addresses.
- **Report bounds.** Fail records and messages are bounded in memory and on disk; aggregate
  counts and grouping must remain consistent across serial and supervised paths.
- **Runner versus engine.** All language behavior and limits are delegated to `Engine` and
  `oxide_vm`; the runner only prepares inputs, manages processes, and judges outcomes.

## Module relationships

- [generated/deps.md](./generated/deps.md) places `oxide_test262` at layer 7 with normal
  dependencies on `oxide_bytecode`, `oxide_compiler`, `oxide_emit`, `oxide_engine`,
  `oxide_kernel`, `oxide_log`, `oxide_net`, `oxide_parser`, `oxide_types`, and `oxide_vm`.
- `oxide_test262` is a top-level entry crate with no reverse normal dependents; the test262
  corpus under `tests/test262/` is its data input.
- `oxide_engine` supplies compile/run and `Engine::new`/`compile_module_source` paths;
  `oxide_net` supplies TCP/Unix listeners and connections for remote/safe modes;
  `oxide_parser` and `oxide_compiler` support module compilation and harness preparation.
- `oxide_log` supplies runner logging; `oxide_kernel` supplies `KernelConfig` and batch
  rebuild boundaries; `oxide_vm` supplies the runtime under test.

## Change points and verification

- Changing test discovery, filters, or skip gates requires checking serial, supervised,
  remote, safe, and chunked modes; keep path ordering deterministic.
- Changing harness assembly or strict/async wrappers requires verifying module and script
  test paths and cache reuse; regressions can appear as broad category failures.
- Changing window transport or supervisor strategy requires testing timeouts, worker crashes,
  heartbeats, failure-log tailing, and last-pc scene reading.
- Changing remote protocol framing requires matching `TcpWindowTransport`, `worker`, safe-mode
  transports, endpoint parsing, and `oxide_net` behavior.
- Changing kernel batching or engine configuration requires checking the 512-realm invariant,
  step-limit skip behavior, and worker engine lifecycle.
- Verify with `cargo nextest run -p oxide_test262`; run focused test262 subsets with
  `cargo run -p oxide_test262 -- <path>` and use supervised mode for full or built-ins runs.

## Known gaps

- The crate is binary-only; runner internals are tested through binary modules and integration
  behavior rather than a public library API.
- The runner's report is a compatibility measurement, not a guarantee for every ECMAScript
  feature or host environment; results depend on the engine revision, build profile, and
  timeout settings.
- Remote and supervised modes add child-process, file, and socket protocols; they are more
  complex than default parallel workers and must be selected explicitly for crash isolation or
  per-test timeout guarantees.
