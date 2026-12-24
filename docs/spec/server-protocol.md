# Server Protocol

This document defines the data protocol used by the persistent `oxide server` process and its
clients. It describes the current implementation under `oxide_cli::server`; see
[SERVER.md](../SERVER.md) for lifecycle and operational guidance.

## Transport and framing

- Transport is either a TCP stream (`host:port`) or a Unix domain socket path.
- A connection carries UTF-8 newline-delimited JSON (NDJSON): one JSON object per line,
  terminated by LF (`\n`). Carriage returns and surrounding whitespace are trimmed by parsers.
- Each frame is tagged by a `type` string in snake_case. Requests and responses use disjoint
  tag sets.
- The maximum frame size is `MAX_FRAME_BYTES = 1 MiB` (1,048,576 bytes). Exceeding it is a
  protocol error; the reader stops reading the frame and the connection should be closed.
- Empty frames, invalid JSON, unknown `type` values, and payload schema mismatches are
  protocol errors. The server replies with an `error` response when the connection can still
  be used, and never panics on malformed input.
- Frames must be complete JSON objects; non-object JSON values, missing fields, wrong field
  types, and unknown fields are invalid.

## Connection lifecycle and authentication

1. The client connects to the endpoint recorded in the sidecar (or supplied directly for
   `--rm`/embedded clients).
2. The first client frame must be `{"type":"auth","token":"<hex>"}`. The token is the
   sidecar's shared token, generated from 32 random bytes and encoded as 64 lowercase hex
   characters.
3. On a matching token the server replies `{"type":"auth_ok"}`. A wrong token or non-auth
   first frame rejects the connection; an old server that does not understand authentication
   may return an error or reject the frame.
4. After authentication the client may send one or more request frames. Responses are sent in
   request order on that connection unless the connection closes. The client is responsible
   for matching responses to requests.
5. Closing a connection drops that client; it does not shut down or drain the server.
   `shutdown` is the explicit graceful-shutdown request; `yield` asks the server to stop
   accepting and hand over ownership.

The server accepts at most 64 concurrent connections. Requests are routed to worker threads;
each worker processes tasks from a bounded queue. A full queue provides backpressure rather
than unbounded memory growth.

## Request frames

A request is a JSON object with a `type` discriminator and fields defined below.

| `type` | Fields | Meaning |
|---|---|---|
| `eval` | `code: string`, `max_steps?: u64` | Compile and execute source. `max_steps` overrides the engine limit for this request. |
| `forge_query` | `target: "code"\|"object"\|"string"\|"property"`, `gc?: bool`, `clear_cache?: bool`, `lookup?: string` | Query or act on shared forge state. |
| `version` | none | Return server version string. |
| `status` | none | Return pool counters and uptime. |
| `health` | none | Return health boolean. |
| `info` | none | Return version, endpoint, PID, and listen address. |
| `shutdown` | none | Request graceful shutdown. |
| `yield` | none | Request handover drain: stop accepting and yield endpoint ownership. |
| `auth` | `token: string` | First-frame authentication. |

`forge_query` targets:

- `code`: bytecode LRU cache; `capacity` is its maximum entries.
- `object`: hidden-class shape table including the root shape.
- `string`: permanent string intern table.
- `property`: per-shape property template cache.

The flags may be combined when meaningful: `gc` runs full session GC on idle pooled VMs,
`clear_cache` clears the bytecode cache, and `lookup` performs a read-only lookup of an
interned string key. A lookup result is either `{"status":"interned","id":<u32>}` or
`{"status":"absent"}`.

## Response frames

Every request produces one response frame with a `type` discriminator.

| Response `type` | Fields |
|---|---|
| `eval_result` | `value?: string`, `error?: string`; at most one is present |
| `forge_status` | `target`, `entries`, `capacity`, `gc_collected?`, `cache_cleared`, `lookup?` |
| `version` | `version: string` |
| `status` | `pool_available: number`, `pool_total: number`, `pool_peak: number`, `uptime_ms: number` |
| `health` | `healthy: boolean` |
| `info` | `version`, `socket_path`, `pid`, `listen_addr` |
| `shutdown` | no additional fields |
| `yield` | no additional fields |
| `auth_ok` | no additional fields |
| `error` | `message: string` |

`eval_result` renders successful completion values as strings using the same formatter as the
CLI `eval` command. On failure `value` is omitted and `error` contains the error text. A
successful `eval` returning `undefined` still carries a value for `undefined`; the client
must distinguish success by the presence of `error`, not by truthiness of `value`.

`forge_status` omits `gc_collected` when `gc` was not requested and omits `lookup` when no
lookup was requested. `cache_cleared` is false unless clearing was performed.

## Errors and limits

Protocol errors use the `error` response:

```json
{"type":"error","message":"unknown protocol type: foo"}
```

The implementation distinguishes invalid JSON, unknown type, malformed payload, empty frame,
and oversized frame. When the frame is too large to read safely the server closes the
connection instead of attempting another response.

Limits apply per connection and per worker:

- Maximum frame: 1 MiB.
- Maximum concurrent connections: 64.
- Worker queue capacity: 8 tasks per worker, providing backpressure.
- Client control timeouts: 5 seconds for connect/read/write on the built-in client.
- Independent `--rm` server idle timeout: defaults to 30 seconds and exits the process when
  idle or disconnected.

## Examples

Evaluate a script:

```json
{"type":"eval","code":"1 + 2"}
```

Response:

```json
{"type":"eval_result","value":"3"}
```

Evaluate with a step cap and receive an error:

```json
{"type":"eval","code":"while (true) {}","max_steps":1000}
```

```json
{"type":"eval_result","error":"step limit exceeded"}
```

Query the code cache and clear it:

```json
{"type":"forge_query","target":"code","clear_cache":true}
```

```json
{"type":"forge_status","target":"code","entries":0,"capacity":512,"cache_cleared":true}
```

Query server status:

```json
{"type":"status"}
```

```json
{"type":"status","pool_available":1,"pool_total":2,"pool_peak":3,"uptime_ms":1532}
```

## Compatibility

The protocol has no separate version number in frames today. Clients should treat response
schemas as versioned with the server build and reject unexpected response types or malformed
responses. The server includes its build version in `version` and `info` responses; use
`oxide server restart` after upgrading binaries so old and new frames are not mixed on one
process.
