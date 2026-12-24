# Persistent Server

`oxide server` manages a long-running process that reuses warmed VM pools for repeated
execution requests. It is intended for local tools and services that want to avoid process
startup and engine initialization costs. The wire protocol is defined separately in
[server-protocol.md](spec/server-protocol.md).

## Modes

### Persistent daemon

`oxide server start` starts a detached daemon on loopback TCP port `4242` by default. The
daemon writes a sidecar identity file and log file under the system temporary directory, then
accepts control and evaluation requests over a TCP endpoint.

```bash
oxide server start
oxide server start --workers 4
oxide server start --host 127.0.0.1 --port 4242
oxide server status
oxide server health
oxide server stop
```

`--host` selects the bind address and `--port` selects the TCP port; port `0` requests an
OS-assigned dynamic port. Keep the default loopback bind unless remote access is intentional
and protected by the host environment.

### Independent `--rm` mode

`oxide server start --rm` starts a standalone server with a process-unique socket path and no
sidecar registration or handover protocol. It exits after the idle timeout or client
disconnect.

```bash
oxide server start --rm
oxide server start --rm --idle-timeout 30
oxide server start --rm --host 127.0.0.1 --port 0
```

Without `--port`, `--rm` uses a Unix socket. With `--port`, it binds a TCP endpoint on
`--host`. `--idle-timeout` is in seconds and defaults to `30`.

### Foreground and watchdog

`--foreground` is used internally by the daemon startup path and is hidden from normal help.
`oxide server watchdog --workers N` runs in the foreground, starts a server, and restarts it
after crashes within a bounded crash budget (5 crashes in a 60-second window stops the
watchdog).

## Well-known files and endpoints

For the persistent daemon, global files use the current user's UID:

| Artifact | Path |
|---|---|
| Sidecar identity | `$TMPDIR/oxide-<uid>.json` |
| Log file | `$TMPDIR/oxide-<uid>.log` |
| Lock file | `$TMPDIR/oxide-<uid>.lock` |
| Default endpoint | `127.0.0.1:4242` |
| Legacy/Unix socket path | `$TMPDIR/oxide-<uid>.sock` |

The sidecar is a single-line JSON snapshot written atomically with exclusive creation and
owner-only permissions. It contains the process id, endpoint text, version, start time,
process start ticks, TCP port, listen address, and shared authentication token. Dynamic pool
state is intentionally not stored in the sidecar; `status`, `health`, and `info` query the
running process.

`cleanup` removes stale sidecar, socket, and lock files when no live server owns them. A Unix
socket file is removed only for Unix endpoints; TCP endpoints have no socket file. The log
file is retained across restarts for diagnostics.

## Request lifecycle

1. A client reads the sidecar, connects to the recorded endpoint with bounded connect/read/
   write timeouts, and sends an `auth` frame containing the shared token.
2. The server replies `auth_ok`; a failed token or wrong first frame rejects the connection.
3. The client sends one tagged request frame such as `eval`, `forge_query`, `status`, or
   `health`; the server replies with one tagged response frame.
4. Evaluation and forge requests are routed round-robin to worker threads over bounded task
   channels. Each worker owns a `VmPool`; all workers share one `KernelCore` so compiled
   modules and interned/shape tables are shared, while VMs remain thread-local.
5. The server limits concurrent connections to 64 and frame size to 1 MiB. Malformed or
   oversized frames return an error response where possible; a frame-too-large condition
   terminates the connection rather than growing memory.

`start` returns after the daemon's readiness probe succeeds. `restart` sends a graceful
shutdown to the old process, waits for exit, starts a new server, and probes it. `shutdown`
and `yield` support graceful drain; `yield` is used by the handover path so the old server
stops accepting before the new one takes ownership.

## Logging and forge queries

`oxide server log` reads the well-known log file. It supports a level threshold
(`error`, `warn`, `info`, `debug`), a line count, and `--follow` polling for new lines.

`oxide server forge <target>` queries internal shared state for `code`, `object`, `string`,
or `property`. The query can report entry counts and capacity, request full session GC on idle
pooled VMs (`--gc`), clear the bytecode LRU cache (`--clear-cache`), or look up an interned
string id (`--lookup <key>`).

## Security and operations

- The server is a local control surface: default TCP binding is loopback, and the shared token
  is required before requests are served. There is no TLS and no multi-user authorization;
  use firewall or OS isolation before exposing it beyond the host.
- Sidecar files contain the token and are written with owner-only permissions. Do not copy
  sidecars between hosts or share them as public configuration.
- Run one persistent server per UID by default; `cleanup` and sidecar exclusivity enforce
  ownership. Use distinct orchestration or containers when multiple independent servers per
  user are needed.
- Logs and sidecar files are local operational artifacts; back them up or rotate logs outside
  the server if retention matters.

## Related documentation

- [CLI.md](CLI.md): command-line flags and control commands
- [server-protocol.md](spec/server-protocol.md): normative frame and message contract
- [architecture/oxide_cli.md](architecture/oxide_cli.md): server module structure
- [SECURITY.md](SECURITY.md): trust model and deployment boundaries
