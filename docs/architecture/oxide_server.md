# oxide_server — persistent server subsystem

`crates/oxide_server` contains the persistent server implementation split out of `oxide_cli`: NDJSON control plane, sidecar identity, evaluation request path, worker pool, process lifecycle, and cleanup. See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities

- `server::sidecar` defines `ServerIdentity` with PID, socket path, version, start time, start-time ticks, port, listen address, and token fields; it creates sidecar files atomically and checks liveness.
- `server::liveness` and `server::cleanup` decide when stale sidecars, processes, and socket files may be reclaimed without killing a live server.
- `server::client` and `server::protocol` implement authenticated NDJSON requests and response frames; the first frame must authenticate with the shared token.
- `server::eval` runs parse, compile, spawn, execute, format, and drop inside `catch_unwind`; `server::forge` reads shared forge state.
- `server::workers` owns a fixed worker-thread pool; `server::server` accepts nonblocking connections (up to 64 in flight) and handles yield/takeover.
- `server::spawn`, `server::log`, and `server::watchdog` cover detached startup, readiness probes, log tailing, crash supervision, and restart budgets.

## Key entry points

- `server::ServerIdentity`, `ServerIdentity::new`.
- `server::client::send_control_request` and `server::eval`.
- `server::server::run_server` and `spawn`/`watchdog` entry points.

## Contracts and invariants

- The sidecar file is the single source of endpoint, token, and version identity for spawned servers; do not hand-edit or duplicate the format outside `sidecar`.
- Authentication happens before any control request; mismatched tokens close the connection without a reply.
- The worker pool is fixed-size and each worker owns its thread-local VM pool; execution requests route through it.
- Transport endpoints use `oxide_net::Endpoint`; TCP and Unix behavior must remain consistent with its contracts.
- Verify changes with `cargo nextest run -p oxide_server` and the `oxide_cli` server integration tests.
