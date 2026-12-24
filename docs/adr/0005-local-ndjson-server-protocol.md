# ADR 0005: Local NDJSON server protocol

## Status

Accepted

## Context

Local tools need repeated JavaScript evaluation and control without paying
startup and engine initialization on each request. The server reuses warmed
VM pools and one shared `KernelCore` and is a local control surface, not an
OS sandbox or multi-tenant service.

## Decision

`oxide server` runs a persistent daemon listening through `oxide_net::Endpoint`
on loopback TCP (`127.0.0.1:4242` by default) or a Unix domain socket. Workers
each own a `VmPool` and share one `Arc<KernelCore>`. Independent `--rm` mode
uses a unique socket path, no sidecar, and an idle timeout.

Transport is UTF-8 newline-delimited JSON: one JSON object per LF-terminated
line, requests and responses tagged by a snake_case `type`. The first frame is
an `auth` request with a shared token from the sidecar, generated from 32
random bytes; a bad token or non-auth frame rejects the connection. Frames are
bounded at 1 MiB, at most 64 connections are accepted, and malformed or
unknown frames yield error responses where possible. The owner-only sidecar is
a single-line JSON identity record with process id, endpoint, version, and
token.

## Consequences

- Positive: line JSON is easy to inspect and script; warmed pools and a shared
  kernel amortize setup; bounds limit malformed or abusive input.
- Negative and costs: the protocol has no version tag, so compatibility relies
  on the sidecar version and matching builds; it has no TLS or per-client
  authorization, so exposure beyond loopback needs external protection; JSON
  parsing and per-connection ordering add overhead.

## References

- [SERVER.md](../SERVER.md)
- [Server protocol](../spec/server-protocol.md)
- [Security](../SECURITY.md)
- [oxide_cli](../architecture/oxide_cli.md)
- [Glossary](../GLOSSARY.md)
