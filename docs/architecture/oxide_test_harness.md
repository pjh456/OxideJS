# oxide_test_harness — shared test runner infrastructure

`crates/oxide_test_harness` contains the generic test-runner infrastructure split out of `oxide_test262`: single-test judgment, failure categorization, reporting, statistics, heartbeat and shard protocols, supervised execution, window transports, and the `$262` host object. See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities

- `judge` classifies `TestOutcome` and `TestResult` as pass, fail, or skip, including negative-test matching, missing-global handling, async `$DONE` results, and failure categories.
- `meta` parses the `/*--- YAML ---*/` test header; `report` captures `FailRecord` values and formats category summaries; `stats` accumulates `RunStats`.
- `heartbeat` writes progress through `.tmp` plus rename and reads both current and legacy header formats; `shard_protocol` defines NDJSON shard frames.
- `window_transport` and `tcp_window_transport` implement the six-operation `WindowTransport` interface.
- `supervise` and `safe_supervise` split test ranges into windows and supervise worker processes with timeouts and restart handling.
- `test262_host` provides the minimal `global`, `evalScript`, `detachArrayBuffer`, `createRealm`, `gc`, and `agent` bindings on the `$262` object.

## Key entry points

- `TestOutcome`, `TestResult`, `RunStats`, `FailRecord`, `Heartbeat`.
- `ShardCommand`, `ShardEvent`, `WindowTransport`.
- `register_host_hook` and `supervise` entry points.

## Contracts and invariants

- Category names and the heartbeat six-field header are cross-process wire contracts; preserve their spelling and ordering.
- Heartbeat updates must be atomic; readers tolerate both the current and legacy headers.
- Supervised workers are isolated processes; a timeout or crash kills only the offending worker and the remaining windows continue.
- Test262-specific corpus discovery, harness prefix registration, and worker loops remain in `oxide_test262`.
- Verify changes with `cargo nextest run -p oxide_test_harness` and the `oxide_test262` and `oxide_vm` suites that consume it.
