# Deployment

OxideJS is built from the Rust workspace and runs on Linux primarily. There is no checked-in
release-packaging workflow or official installer in this repository; build the binaries from
a pinned revision and package them for your target environment.

## Build artifacts

Build optimized binaries with the repository release profile:

```bash
cargo build --release --locked -p oxide_cli -p oxide_test262
```

The resulting executables are:

- `target/release/oxide`: CLI, REPL, benchmarks, and persistent server
- `target/release/test262-runner`: test262 conformance runner

The release profile uses `opt-level = 2`, LTO off, parallel code generation, and
`panic = "abort"`. Build with the repository's Rust toolchain file or a compatible stable
toolchain. On x86_64 Linux the workspace config expects `mold` and `sccache`; remove or
override those local config entries only in a controlled build environment.

## Installing the CLI and server

There is no package manager artifact in this repository. Copy the built `oxide` binary to a
stable location on `PATH`, or run it directly from a checkout for development.

For a system service, create a dedicated OS user and service unit that runs the binary with
the working directory and environment you control. The server's well-known files are derived
from the running user's UID and temporary directory:

- sidecar: `$TMPDIR/oxide-<uid>.json`
- log: `$TMPDIR/oxide-<uid>.log`
- lock: `$TMPDIR/oxide-<uid>.lock`

Ensure `TMPDIR` is appropriate for a daemon and has the permissions required by the service
user. Do not run multiple independent persistent servers under the same user without planning
their endpoint ownership; `oxide server cleanup` removes stale files when no live server owns
them.

## Running the persistent server

Start the persistent daemon and verify it:

```bash
oxide server start --workers 4
oxide server health
oxide server status
oxide server log --lines 100
```

Default binding is loopback TCP `127.0.0.1:4242`. Use `--host` and `--port` only when the
network policy permits it; there is no TLS or multi-user authentication on the server itself.
See [SECURITY.md](SECURITY.md) before exposing it beyond localhost.

Stop and restart operations:

```bash
oxide server stop
oxide server restart
oxide server cleanup
```

`restart` asks the active server to shut down gracefully, waits for it to exit, starts a new
process, and probes readiness. The watchdog can supervise a server in the foreground:

```bash
oxide server watchdog --workers 4
```

The watchdog restarts the server after crashes with a bounded crash budget; it is a process
supervisor, not a replacement for systemd, containers, or another orchestrator with logging
and resource policies.

## Upgrades and rollback

Keep the built `oxide` binary and its configuration alongside the release revision. Since
sidecar/log files are local operational state, an upgrade should stop the old server, replace
the binary, and start the new server; stale sockets and sidecars can be cleaned with
`oxide server cleanup`. Verify with `oxide server version`, `oxide server health`, and a small
`eval` request. For rollback, restore the previous binary and restart; sidecars are rewritten
at startup and the protocol has no persistent database to migrate.

For libraries embedded in a Rust application, pin the workspace revision in `Cargo.lock` or a
path/vendor checkout and update the embedding code when upgrading; see
[EMBEDDING.md](EMBEDDING.md).

## Conformance runner deployment

`test262-runner` is independent of the server. It needs the test262 corpus at
`tests/test262/` (a submodule in a source checkout) and optionally the supervised worker
settings for full runs. For CI or a dedicated conformance host, use supervised mode for
bounded timeouts and crash recovery; see [TESTING.md](TESTING.md). It does not require the
persistent server.

## Platform notes

- Linux is the primary tested target (`ubuntu-latest` in CI).
- Unix-socket transports and server cleanup paths are Unix-specific; TCP is the portable
  transport choice.
- macOS and Windows builds are not part of the current CI matrix; audit platform-specific
  server and test262 transport code before promising support.
- `sccache` and `mold` are development build conveniences. A production build host may use
  normal Cargo settings after adjusting `.cargo/config.toml`.

## Related documentation

- [SERVER.md](SERVER.md): server modes, files, and operational controls
- [SECURITY.md](SECURITY.md): trust boundaries and checklist
- [TESTING.md](TESTING.md): test262 runner and ASan gate
- [CLI.md](CLI.md): command reference
