# oxide_test262 — test262 conformance runner

`crates/oxide_test262` (layer 14; normal dependencies: `oxide_builtins_module`, `oxide_builtins_typed_arrays`, `oxide_bytecode`, `oxide_compiler`, `oxide_emit`, `oxide_engine`, `oxide_kernel`, `oxide_log`, `oxide_net`, `oxide_parser`, `oxide_runtime_api`, `oxide_types`, `oxide_vm`)

## Responsibilities and boundaries

- Builds the `test262-runner` binary (a binary-only crate).
- Discovers test262 files, prepares harness prefixes, runs each test via `Engine`.
- Classifies results as pass, fail, or skip.
- Supports serial, parallel worker windows, supervised child windows,
- remote shards, crash-isolated safe mode, and chunked child execution.
- Gives failure categories, aggregate stats, grouped failure reports.
- Gives heartbeat files, failure logs, last-pc snapshots, window transport.
- Gives a loopback TCP/Unix frame protocol for supervisor/worker.
- Does not implement ECMAScript behavior; it reports the engine's behavior.
- Does not own the repo compatibility promise (in the compatibility docs).

## Key entry points and types

- `main.rs`: entry, CLI/env parsing, mode dispatch, worker orchestration.
- `config::RunConfig`: root, path filter, run modes, `--no-skip`, `--no-regalloc`.
- `config::RunConfig` also has `--no-fail-list` and remote endpoint setup.
- `discovery`: finds and orders `.js` tests, applies the path filter.
- `harness::HarnessSources`: embedded sources, `includes` assembly, wrappers.
- `judge::TestOutcome`/`TestResult`: pass/fail/skip with negative tests.
- `stats::RunStats`/`report`: counts, categories, subkeys, bounded records.
- `window_transport`: windows, heartbeats, failure merge, last-pc, frames.
- `supervise`, `safe_supervise`, `worker`, `chunked`: mode strategies.
- `runner::Test262ModuleLoader`: module loader for relative imports.

## Internal data flow

1. `main` parses `RunConfig`, sets logging, filters paths, picks a mode.
2. The worker path splits the range into contiguous windows across threads.
3. Each worker builds its own `Engine` (VM/session state is thread-affine).
4. Each worker thread owns its pool and runs its window in order.
5. Workers rebuild kernel/engine every `OXIDE_TEST262_KERNEL_BATCH` tests.
6. The batch defaults to 256 and is clamped to the 512-realm limit.
7. Per test the runner assembles harness + test source, applies wrappers.
8. It compiles (script or module loader) and borrows a VM via `Engine::spawn`.
9. It feeds the outcome to `judge`; the guard returns the VM on drop.
10. Clean VMs reuse after `Vm::full_reset`; unwound VMs are discarded.
11. Config: minimal pool (0 to 1), 50M-step limit, depth limit 256.
12. Supervised mode cuts `OXIDE_TEST262_WINDOW` windows into child workers.
13. `OXIDE_TEST262_SUPERVISORS` sets concurrent supervised windows (default 16).
14. Each child writes heartbeats, failure lines, and last-pc scenes.
15. The supervisor enforces wall timeouts, kills a stuck worker, resumes after.
16. `LocalFileWindowTransport` handles the file protocol.
17. Remote supervision binds a loopback TCP endpoint, one conn per window.
18. `TcpWindowTransport` swaps NDJSON frames with `--worker`, auth by token.
19. Frames carry heartbeats, failures, scenes, and done events.
20. Safe mode uses a Unix socket variant for crash-isolated workers.
21. The runner aggregates into `RunStats`, prints pass/fail/skip totals.
22. It emits categories, sample fail lists, directory/subkey groupings.
23. `--verbose` adds lines; `--no-fail-list` drops the list, keeps stats.
24. `--version` reports the git short hash from `build.rs`.
25. Chunk mode spawns child processes and parses each summary line.

## Contracts and invariants

- **Worker isolation.** Each worker engine owns its `KernelCore`, pool, VMs.
- VM/session state is thread-affine; each worker thread owns its pool.
- `KernelCore` is `Send`/`Sync`, shareable through `Arc`.
- Kernel batching stays at or below the 512-realm limit.
- The env override is clamped to `MAX_KERNEL_BATCH`.
- **VM reuse.** Each test borrows a VM from its pool via `Engine::spawn`.
- Returning the guard recycles clean VMs via `Vm::full_reset`.
- A test never sees another test's leftovers.
- **Deterministic discovery.** Paths are found and ordered deterministically.
- Path filters apply the same way in direct, supervised, remote modes.
- **Outcome classification.** Pass/fail/skip come from metadata, result, limits.
- Step-limit failures are skips unless `--no-skip` is set.
- Negative tests expect the recorded failure; async tests await completion.
- **Harness fidelity.** Each test gets its declared includes plus wrappers.
- Prefixes are cached per worker but match per-test assembly.
- **Timeout and crash recovery.** Supervised windows need per-test timeouts.
- A crashed worker is recovered from its window offset via heartbeats/logs.
- Earlier results past the offending test are not lost.
- **Protocol bounds.** Frames are length-bounded, authed in remote mode.
- Malformed frames return protocol errors, not panics.
- Remote endpoints are loopback only.
- **Report bounds.** Fail records and messages are bounded in memory/disk.
- Counts and grouping stay consistent across serial and supervised paths.
- **Runner versus engine.** Language behavior is delegated to `Engine`/`oxide_vm`.
- The runner preps inputs, manages processes, judges outcomes.

## Module relationships

- [generated/deps.md](./generated/deps.md) places `oxide_test262` at layer 7.
- Normal deps: `oxide_bytecode`, `oxide_compiler`, `oxide_emit`, `oxide_engine`,
- `oxide_kernel`, `oxide_log`, `oxide_net`, `oxide_parser`, `oxide_types`, `oxide_vm`.
- `oxide_test262` is a top-level entry crate, no reverse normal dependents.
- The test262 corpus under `tests/test262/` is its data input.
- `oxide_engine` gives compile/run and `Engine::new`/`compile_module_source`.
- `oxide_net` gives TCP/Unix listeners/conns for remote/safe modes.
- `oxide_parser`/`oxide_compiler` support module compile and harness prep.
- `oxide_log` gives logging; `oxide_kernel` gives `KernelConfig` and rebuilds.
- `oxide_vm` gives the runtime under test.

## Change points and verification

- Changing discovery/filters/skip gates: check serial, supervised, remote,
- safe, chunked modes; keep path order deterministic.
- Changing harness assembly/wrappers: verify module and script test paths.
- Regressions can show up as broad category failures.
- Changing window transport/supervisor: test timeouts, crashes, heartbeats,
- failure-log tailing, last-pc scene reading.
- Changing remote framing: match `TcpWindowTransport`, `worker`, safe mode,
- endpoint parsing, `oxide_net`.
- Changing kernel batching/config: check 512-realm invariant, step-limit
- skips, worker engine lifecycle.
- Verify: `cargo nextest run -p oxide_test262`; focused subsets via
- `cargo run -p oxide_test262 -- <path>`; supervised for full/built-ins.

## Known gaps

- Binary-only crate; internals tested via binary modules and integration.
- The report is a compatibility measurement, not a per-feature guarantee.
- Results depend on engine revision, build profile, timeout settings.
- Remote/supervised modes add child-process, file, socket protocols.
- They are pricier than default parallel workers; pick them for crash
- isolation or per-test timeout guarantees.