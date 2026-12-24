# oxide_net — transport abstraction over Unix sockets and TCP

`crates/oxide_net` (layer 0, zero external dependencies; uses `std::net` and `std::os::unix::net`). See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities and boundaries

- Provides thin enums that unify Unix domain socket and TCP transport handles behind one operation surface: `Conn`, `Listener`, and `Endpoint`.
- Gives callers a transport-independent handle for nonblocking mode, accepting connections, cloning, read timeouts, write timeouts, and complete writes, plus `Read` and `Write` implementations for streaming frame I/O.
- Implements `std::io::Read` and `std::io::Write` on `Conn` so buffered frame readers and frame writers can wrap a connection directly without matching on the transport arm.
- Describes a listen target through `Endpoint`, which is the single source of truth for server configuration, sidecar identity text, and cleanup decisions.
- Supports Unix domain sockets and TCP only; both arms use blocking std sockets with optional nonblocking mode.
- Does not bind or connect sockets; callers construct `std::os::unix::net::UnixListener`, `UnixStream`, `std::net::TcpListener`, or `TcpStream` handles and wrap them in the enums.
- Does not implement framing, protocol parsing, authentication, sidecar serialization, path policy, or async runtime integration. Those live in `oxide_cli` and `oxide_test262`.

## Key entry points and types

- `crates/oxide_net/src/lib.rs`: exposes `pub mod transport` and re-exports `Conn`, `Listener`, and `Endpoint`; there are no other top-level items.
- `crates/oxide_net/src/transport.rs::Conn`: `Debug` enum with `Unix(UnixStream)` and `Tcp(TcpStream)` arms.
- `crates/oxide_net/src/transport.rs::Listener`: `Debug` enum with `Unix(UnixListener)` and `Tcp(TcpListener)` arms.
- `crates/oxide_net/src/transport.rs::Endpoint`: `Debug + Clone + PartialEq + Eq` enum with `Unix(PathBuf)` and `Tcp(SocketAddr)` arms.
- `Conn::try_clone`, `Conn::set_read_timeout`, `Conn::set_write_timeout`, and `Conn::write_all`: inherent connection operations, alongside `Read` (`read`) and `Write` (`write`, `flush`) implementations.
- `Listener::set_nonblocking`, `Listener::accept`, and `Listener::local_addr`: inherent listener operations; `accept` returns `io::Result<Conn>` and discards the peer address.
- `Endpoint::socket_path`, `Endpoint::describe`, and `Endpoint`'s `Display` implementation: endpoint representation helpers.

The crate root exposes no other modules or items; `pub mod transport` and the three re-exports are the complete public surface.

## Internal data flow

1. Callers construct transport handles outside this crate. Server paths bind a `UnixListener` or `TcpListener` and wrap it as `Listener::Unix` or `Listener::Tcp`; client paths connect a `UnixStream` or `TcpStream` and wrap it as `Conn::Unix` or `Conn::Tcp`.
2. `crates/oxide_cli/src/server/server.rs::bind_listener_endpoint` wraps binding by `Endpoint`: the Unix arm calls `UnixListener::bind`, and if binding fails while the path exists it removes the stale socket file and retries once; the TCP arm calls `TcpListener::bind` directly without retry. The wrapper `bind_listener` removes the sidecar file when binding fails.
3. `crates/oxide_cli/src/server/server.rs` then serves through nonblocking accept loops. `accept_loop` calls `set_nonblocking(true)` and repeatedly calls `accept()`: a successful connection is dropped if in-flight connections reach `MAX_CONCURRENT_CONNECTIONS` (64), otherwise an I/O thread is spawned and counted; `WouldBlock` sleeps for 10 milliseconds; other errors return `AcceptFailed`. `rm_accept_first` uses the same nonblocking poll pattern with an idle deadline.
4. Accepted connections are used as `Conn` handles for per-connection frame I/O. Writers use `write_all`; readers use the `Read` implementation through buffered readers. Writer/reader separation typically calls `try_clone` to obtain a second handle over the same socket.
5. `crates/oxide_cli/src/server/client.rs` matches on `Endpoint::Unix` or `Endpoint::Tcp` in `connect_with_timeout`: it connects in a spawned thread and waits on a channel with a 5-second `CONNECT_TIMEOUT`, then sets read and write timeouts to the same duration, clones a writer handle, and wraps the original in a buffered frame reader. Handover code in `server.rs::yield_and_takeover` connects per endpoint arm directly, sets a 5-second read timeout, clones the writer, and exchanges protocol frames.
6. Sidecar handling in `crates/oxide_cli/src/server/sidecar.rs` stores `endpoint.describe()` in identity fields (`socket_path` and `listen_addr`) and parses the text back in `parse_endpoint`: text that parses as `SocketAddr` becomes `Endpoint::Tcp`, otherwise it becomes `Endpoint::Unix`. Cleanup and stale-file removal consult `Endpoint::socket_path()` so only Unix endpoints delete a socket file.
7. The test262 supervisor in `crates/oxide_test262/src/supervise.rs` binds a TCP listener and shares `Arc<Listener>` across windows, using `local_addr` to report the actual OS-assigned port. Safe mode in `crates/oxide_test262/src/safe_supervise.rs` binds a Unix listener and wraps it the same way. `crates/oxide_test262/src/tcp_window_transport.rs` stores an `Arc<Listener>`, an optional writer `Conn`, and a `FrameReader<BufReader<Conn>>` reader; after the authentication handshake it clears the read timeout and sets the inner stream nonblocking so polling reads can distinguish `WouldBlock` from disconnect.
8. `crates/oxide_test262/src/worker.rs::connect_with_retry` selects the arm from the endpoint text itself: strings containing `:` connect as `Conn::Tcp`, all others connect as `Conn::Unix`, retrying every 100 milliseconds for up to 30 seconds.

## Contracts and invariants

- Each arm delegates to the corresponding std method with the same semantics. New connection or listener operations must be implemented for both arms to preserve this transport-neutral surface.
- `Listener::accept` intentionally drops peer addresses because Unix and TCP address types differ. Any caller needing the source address requires a signature extension.
- In nonblocking mode, `accept` with no pending connection returns an `io::ErrorKind::WouldBlock` error; polling loops depend on this behavior to distinguish idle rounds from real failures.
- `Conn::try_clone` follows std `try_clone` semantics: the new handle shares the underlying socket with the original, so the write side is shared while each handle has its own read side. OS-level clone failures propagate as `io::Error`.
- A `None` read or write timeout means no timeout and allows indefinite blocking. Timeout expiry surfaces as an `io::Error` from the underlying std socket operation.
- `Conn::write_all` writes the complete buffer in order; an empty slice succeeds as a no-op. `Read` and `Write` delegate directly to the wrapped stream, and `Write::flush` delegates to the stream flush.
- `Listener::set_nonblocking` delegates to the wrapped listener and affects subsequent `accept` calls; in nonblocking mode a ready connection still yields `Ok(Conn)` and a lack of connections yields `WouldBlock`.
- `Listener::local_addr` returns a text form: the socket path for Unix listeners (taken from `SocketAddr::as_pathname`, or an empty string when unnamed) and `host:port` for TCP listeners. Binding TCP port 0 reports the OS-assigned nonzero port.
- `Endpoint::socket_path` returns `Some` only for `Unix`; `describe` returns the lossy path text for Unix and `SocketAddr` display text for TCP, and `Display` delegates to `describe`. Non-UTF-8 Unix paths therefore appear with replacement characters in sidecar text.
- `Endpoint` derives `Clone`, `PartialEq`, and `Eq`, allowing configuration copies and endpoint comparisons; connection paths clone the endpoint to move it into a worker thread.
- `Endpoint` round-trips through `describe` and `oxide_cli`'s `parse_endpoint` for both Unix paths and TCP `addr:port` forms; the Unix arm corresponds to a filesystem entry while the TCP arm does not.
- The crate has an empty dependency list in `crates/oxide_net/Cargo.toml` and performs no path or address policy beyond enum dispatch and the two `Endpoint` helper methods.

## Module relationships

- `oxide_net` is a layer-0 foundation with two reverse normal dependencies in [generated/deps.md](./generated/deps.md): `oxide_cli` and `oxide_test262`.
- `oxide_cli` consumes `Conn`, `Listener`, and `Endpoint` across `crates/oxide_cli/src/main.rs`, `server/server.rs`, `server/client.rs`, `server/sidecar.rs`, `server/cleanup.rs`, `server/liveness.rs`, and `server/spawn.rs`. Integration tests `server_client.rs`, `server_cli.rs`, `server_signal_int.rs`, and `server_signal_term.rs` also reference `Endpoint` or `Conn`.
- In `oxide_cli`, `Endpoint` is also the shared value passed between CLI configuration, sidecar identity creation, spawn readiness probes, cleanup, and liveness scanning, while `Conn` and `Listener` appear in the server loop, client requests, and protocol tests.
- Both `crates/oxide_cli/src/server/sidecar.rs::remove_stale` and `crates/oxide_cli/src/server/cleanup.rs::remove_files` also gate socket file deletion on `Endpoint::socket_path()`, mirroring shutdown cleanup and keeping TCP endpoints free of file removal.
- `crates/oxide_cli/src/server/sidecar.rs::rm_socket_path` builds the independent-server socket path pattern (`oxide-rm-<pid>-<nanos>.sock` in the temp directory) that is wrapped as `Endpoint::Unix`; the crate does not generate such paths itself.
- `oxide_test262` consumes `Listener` and `Conn` in `supervise.rs`, `safe_supervise.rs`, `tcp_window_transport.rs`, and `worker.rs` for remote and crash-isolated concurrency modes.
- `oxide_log` and other workspace crates do not depend on `oxide_net`; logging and transport remain independent layer-0 foundations with no edge between them.

## Change points and verification

- Adding a transport variant to `Conn`, `Listener`, or `Endpoint` requires updating every match arm in `crates/oxide_net/src/transport.rs`, plus exhaustive matches and policy decisions in consumers such as `oxide_cli` sidecar parsing and socket cleanup.
- Changing `describe` or `local_addr` output affects sidecar identity text, `parse_endpoint` round-tripping, liveness and cleanup decisions, and remote supervisor port reporting.
- Preserve the `WouldBlock` contract and nonblocking behavior of `accept` when modifying listener methods; server accept loops and test262 transports depend on it.
- Keep `try_clone` semantics and timeout mapping aligned with std; do not introduce behavior differences between the Unix and TCP arms. Note that some callers set nonblocking mode on the inner std stream after matching `Conn::Unix` or `Conn::Tcp`; any enum shape change affects those matches too.
- Keep `Endpoint::socket_path` returning `None` for TCP so cleanup paths skip file removal for non-file endpoints.
- Verify changes with `cargo nextest run -p oxide_net`. Unit tests in `crates/oxide_net/src/transport.rs` cover the contracts: `unix_loopback_roundtrip` and `tcp_loopback_roundtrip` exercise accept, clone, timeouts, and `write_all`; `tcp_local_addr_dynamic_port` and `unix_local_addr` check local address text; `nonblocking_accept_would_block` checks `WouldBlock` on both arms.
- Integration behavior is exercised in `oxide_cli` server tests and `oxide_test262` supervisor and transport tests; run the relevant package tests when changing endpoint text handling or connection semantics.
- The transport unit tests create per-process temporary directories under the system temp directory and remove their socket files after each case.

## Known gaps

- Peer addresses are discarded by `accept`, so consumers cannot log or authorize remote endpoints through this layer.
- Endpoint parsing policy lives in `oxide_cli::server::sidecar::parse_endpoint` rather than in `oxide_net`, so the text format is defined outside the enum it represents.
- Socket construction, connection retries, and stale socket-file cleanup are left to callers; there are no shared bind or connect helpers here.
- The transport is built on blocking std sockets with optional nonblocking mode; there is no async adapter in this crate.
- `Endpoint` does not provide conversion helpers to `Conn` or `Listener`; binding, connecting, stale-socket retry, and sidecar parsing remain caller responsibilities.
