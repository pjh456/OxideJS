# Compatibility

OxideJS implements a practical ECMAScript subset with a test262 conformance suite. This page
describes what the compatibility number means, which surfaces are covered, and what is not
promised.

## How compatibility is measured

The `oxide_test262` runner executes tests from the vendored `tests/test262/` submodule. It
discovers test files, prepends declared harness includes and strict/async wrappers, compiles
and runs each test through `Engine`, and classifies the result as pass, fail, or skip. The
runner reports totals by test file and failure category; `--supervise` adds per-test timeout
and crash recovery for long or unstable runs.

A published snapshot is recorded under
[docs/generated/test262-report.md](generated/test262-report.md) with the runner command, build
profile, tested revision, and environment. Compatibility figures are measurements for that
specific revision and configuration, not a permanent contract. Build profile, timeout,
`--no-skip`, and engine changes can move the number.

To reproduce a subset locally:

```bash
cargo run -p oxide_test262 -- tests/test262/test/language/expressions/addition
cargo run -p oxide_test262 -- tests/test262/test "literals/string"
```

For a full or `built-ins/` run, use supervised mode as described in [TESTING.md](TESTING.md).

## Supported language surface

The engine provides:

- A parser over `oxc` with script and module grammar, strict-mode checks, early-error
  handling, and sloppy call-LHS compatibility rewriting.
- Bytecode compiler passes for IR emission, constant folding, conservative and precise dead
  code elimination, CFG/liveness analysis, register allocation, and module flattening.
- A register-based VM with closures, classes, generators, async functions, Promises,
  top-level await, modules, `try`/`catch`/`finally`, direct and indirect `eval`, and the
  `with` statement.
- Session-level non-moving mark-sweep GC and configurable execution limits.
- Native ECMAScript built-ins including `Object`, `Function`, `Array`, `String`, `Number`,
  `Boolean`, `Math`, `Date`, `RegExp`, `JSON`, `Error`, `Symbol`, `BigInt`, collections,
  typed arrays, `ArrayBuffer`/`SharedArrayBuffer`/`DataView`/`Atomics`, `Proxy`, `Reflect`,
  `Temporal`, iterators, and `DisposableStack`/`AsyncDisposableStack`.
- Host-style features implemented in the built-ins crate: `Event`, `EventTarget`,
  `MessageChannel`/`MessagePort`, `BroadcastChannel`, worker support, `structuredClone`, and
  cross-thread `MessageValue`.

## Known limitations

- There is no JIT compiler; execution is interpreted from bytecode.
- `Intl` is an initial skeleton, not a complete locale-data implementation.
- `WeakSet`, `WeakRef`, and `FinalizationRegistry` are still stubs that throw `TypeError`;
  `Proxy` and `WeakMap` are implemented.
- The runtime does not provide browser DOM APIs, a Node.js compatibility layer, a package
  manager, or a general filesystem/network API to JavaScript. ES module loading in the CLI
  and engine can read local files through `FileModuleLoader`; this is a host capability, not
  a Node-style standard library.
- `oxide_cli`'s `test` subcommand is a placeholder. Use the dedicated `test262-runner` binary
  or repository tests.
- The persistent server is a local process-control surface for evaluation and forge queries,
  not a multi-tenant service or a remote REPL security boundary.

## Platform support

The Rust workspace targets Linux primarily, with portable standard-library paths used where
possible. The server's Unix-socket transport is Unix-specific; TCP is available for portable
local operation. Windows support is not guaranteed by the current CI matrix, and Unix-only
paths in server cleanup and test262 safe mode require a Unix host.

## Reporting compatibility changes

When changing parser coverage, VM behavior, built-ins, or test262 judging:

1. Run focused test262 paths first, then supervised full runs if the change is broad.
2. Update the generated compatibility report when publishing a new snapshot.
3. State the build profile, command, and revision with any reported percentage.
4. Do not present a single percentage as coverage of every ECMAScript edition or host
   environment; report the tested suite and configuration.
