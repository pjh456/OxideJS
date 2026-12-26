# oxide_cli — command-line frontend and persistent server host

`crates/oxide_cli` (layer 14; normal dependencies: `oxide_async`, `oxide_builtins_host`, `oxide_bytecode`, `oxide_code_cache`, `oxide_compiler`, `oxide_engine`, `oxide_kernel`, `oxide_log`, `oxide_net`, `oxide_parser`, `oxide_runtime_api`, `oxide_types`, `oxide_vm`)

## Responsibilities and boundaries

- Builds the `oxide` binary: subcommands `eval`, `run`, `compile`, `bench`, `server`, and the
  placeholder `test`, plus an interactive REPL when no subcommand is given.
- Exposes a library target used by the binary and tests: `format_js_value` for completion
  rendering and the `server` subsystem module.
- Implements the persistent server lifecycle (`start`, `stop`, `status`, `health`, `info`,
  `version`, `cleanup`, `restart`, `log`, `forge`, `watchdog`) with persistent daemon and
  `--rm` independent modes.
- Implements the NDJSON request/response protocol, sidecar identity files, token
  authentication, worker threads, and VM pools for server requests.
- Provides the `bench` subsystem for JavaScript stress workloads, delegated Rust benchmarks,
  leak checks, allocation-cost checks, baseline persistence, and profile counters.
- Does not implement JavaScript language semantics, built-in methods, compiler passes, or
  session GC; it assembles engines, VMs, transport, and reporting around those crates.
- Does not provide a full external server specification inside this document; the protocol
  contract belongs in the server protocol specification.

## Key entry points and types

- `main.rs::Cli` and `Commands` (`crates/oxide_cli/src/main.rs`): clap-based command
  definitions and global flags `-v`/`-q` for log level and `--profile` for counter snapshots.
- `eval` and `run`: execute inline source or a file. `run` supports `--repeat` and both
  commands support `--trace`; `.mjs` files are compiled as ES modules and other files use
  unambiguous script/module detection.
- `compile`: prints compiled module output; `-e` accepts an expression, a positional path
  accepts a file, and `--no-dce`/`--no-regalloc` select debug pipeline variants.
- `bench`: mode selector (`js`, `rust`, `leak`), filters, warmup and iteration counts,
  `--update-baseline`, and instruction sampling options; baseline JSON/Markdown live in the
  repository root.
- `server`: server configuration, worker count, TCP host/port, `--rm` mode, idle timeout, and
  foreground/daemon startup. `ServerCommands` also exposes log filtering, forge queries, and
  watchdog control.
- `format_js_value` (`src/lib.rs`): stable value rendering shared by eval and server
  responses; strings are quoted, functions print `[Function]`, settled Promises expand,
  objects walk shape chains, and arrays render element ranges.
- Server modules under `src/server/`: `protocol` (NDJSON frames), `server` (daemon and
  independent mode), `client`, `workers`, `sidecar`, `liveness`, `cleanup`, `spawn`,
  `watchdog`, `log`, and `forge` query helpers.

## Internal data flow

1. The CLI parses global flags and a subcommand, constructs `KernelConfig` from verbosity,
   creates an `Engine`, and dispatches the command. Eval/run/compile paths use the engine's
   compile and pool APIs; eval/run print completion values or errors and map failures to a
   nonzero exit code.
2. The REPL keeps a persistent VM and persistent compilation context. Top-level `let` and
   `const` bindings remain observable across REPL entries through `repl_persist`.
3. The persistent server creates an identity sidecar with process id, endpoint, version,
   timing, and shared token. It binds a Unix socket or TCP listener through `oxide_net`,
   starts worker threads, and each worker owns its own `VmPool` while sharing one
   `Arc<KernelCore>`.
4. Clients send one JSON object per line tagged by `type`; protocol parsing bounds frame size
   and converts malformed, unknown, empty, or oversized frames into error responses rather
   than panicking. Valid eval and forge requests are routed to worker channels and answered
   with tagged response frames.
5. Server startup and control commands use `oxide_net::Endpoint` for transport selection,
   sidecar/liveness records for process discovery, and cleanup helpers that remove stale
   sockets or files only for Unix endpoints. The watchdog supervises a foreground server with
   a bounded crash budget.
6. The logging setup is selected by the server path: persistent startup initializes
   `oxide_log` with a fixed log file near the sidecar, while `--rm` mode reaches the engine's
   kernel logging initialization. `log` reads and filters the persisted log lines by level
   and tail count.
7. `bench` iterates stress scripts or delegates to Rust benches, records metrics and baseline
   comparisons, and reports deterministic versus informational columns through the bench
   output layer. `--profile` prints counters captured by the VM/kernel.

## Contracts and invariants

- **Eval and run semantics.** `eval` returns and prints a completion value under REPL
  semantics; `run` executes script semantics without printing the completion value. `.mjs`
  always uses module grammar; module execution failure terminates remaining `--repeat`
  iterations and propagates a nonzero exit code.
- **Server isolation.** Each worker owns a separate `VmPool` but shares `KernelCore`; requests
  must not leak mutable VM/session state across workers, and VM reuse goes through
  `VmGuard`/`full_reset`.
- **Protocol robustness.** One line is one JSON frame; malformed and oversized frames produce
  error responses. Frame size and concurrency limits are enforced at the server boundary.
- **Identity and transport.** Endpoint text round-trips through sidecar identity; Unix
  endpoints own a socket path while TCP endpoints do not. Cleanup removes socket files only
  for Unix endpoints.
- **Authentication boundary.** The persistent server requires a shared token from sidecar
  identity; `--rm` independent mode uses a unique endpoint and exits after idle timeout or
  disconnect.
- **Logging contract.** CLI verbosity maps to `KernelConfig::log_levels` (`-v` info, `-q`
  off, default error); server log readers depend on the compact log line layout.
- **Benchmark contract.** Deterministic metric columns are the regression gate; wall-time
  columns are informational. `benchmark_baseline.json` and the generated Markdown report are
  the persisted baseline artifacts.
- **Version contract.** `build.rs` injects the short git commit into `--version`; a build
  without git reports `unknown` without failing.
- **No hidden engine behavior.** The CLI formats and routes results; language behavior and
  execution limits remain owned by engine, compiler, VM, and kernel crates.

## Module relationships

- [generated/deps.md](./generated/deps.md) places `oxide_cli` at layer 7 with normal
  dependencies on `oxide_bytecode`, `oxide_code_cache`, `oxide_compiler`, `oxide_engine`,
  `oxide_kernel`, `oxide_log`, `oxide_net`, `oxide_parser`, `oxide_types`, and `oxide_vm`.
- `oxide_cli` is a top-level entry crate with no reverse normal dependents; integration tests
  exercise its server library through `run_server` and the public `server` module.
- `oxide_engine` supplies compile/eval/pool orchestration; `oxide_net` supplies Unix/TCP
  `Conn`, `Listener`, and `Endpoint`; `oxide_log` supplies subsystem log macros and filters.
- `oxide_compiler` supplies configured `Compiler` construction for flags; `oxide_code_cache`
  exposes forge state for `/forge` queries; `oxide_vm` supplies VM/pool execution and value
  rendering helpers.

## Change points and verification

- Adding a CLI subcommand requires updating `Cli`/`Commands`, dispatch in `main.rs`, help
  text, exit-code behavior, and user documentation in `docs/CLI.md`.
- Changing server modes, framing, token handling, or sidecar fields requires coordinating
  `protocol.rs`, `server.rs`, `workers.rs`, `sidecar.rs`, client code, and the server
  protocol specification.
- Changing `Endpoint` text or transport behavior affects sidecar round-tripping, cleanup,
  liveness checks, and test262 remote supervisor transports in `oxide_net` consumers.
- Changing logging format affects server log filtering and tests; keep the second whitespace
  field contract aligned with `oxide_log`.
- Changing bench options or baseline formats affects `benchmark_baseline.json`,
  `docs/generated/benchmark-baseline.md`, and `docs/BENCHMARKING.md`.
- Verify with `cargo nextest run -p oxide_cli`; server integration tests cover client,
  spawn, signal, cleanup, and log paths; run stress/bench tests only for benchmark changes.

## Known gaps

- The `test` subcommand is an unimplemented placeholder that exits with a fixed failure code.
- The server protocol is defined by the implementation and the separate protocol spec; older
  client/server versions are not guaranteed compatible.
- Configuration is primarily command-line and environment driven; there is no user config
  file or package-manager integration in this crate.
- Windows is not a transport target for the Unix-socket paths in this crate; TCP remains the
  transport-neutral path.
