# oxide_diag — typed compile-time errors

`crates/oxide_diag` is a layer-0 foundation with no internal crate dependencies. It provides the typed compile-time error enum used by emit, compiler, and runtime API boundaries. See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities

- Define `CompileError` (`crates/oxide_diag/src/lib.rs`) with the variants `NotDefined { name }`, `BeforeInitialization { name }`, and `Unsupported { detail }`.
- Generate `Display` and `Error` through `thiserror` derive. Each variant's message matches the former symbol-lookup `format!` text verbatim.
- Provide `From<CompileError> for String` so existing `Result<_, String>` call sites can propagate the error with `?` without changing their signatures.

## Key entry points

- `crates/oxide_diag/src/lib.rs::CompileError` — `Debug + Clone + PartialEq + Eq + Error`.
- `impl From<CompileError> for String` — converts through `Display`.

## Contracts and invariants

- `NotDefined` renders `Identifier '<name>' is not defined`; `BeforeInitialization` renders `Cannot access '<name>' before initialization`; `Unsupported` renders `detail` verbatim.
- Consumers match on variants for control flow. Do not add string matching on error messages.
- New variants need matching `Display` text and a corresponding update in `oxide_emit` callers.
- Verify changes with `cargo nextest run -p oxide_diag`.
