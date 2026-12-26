# oxide_builtins — native ECMAScript built-in objects and host features

`crates/oxide_builtins` (layer 9; normal dependencies: `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_intl`, `oxide_builtins_iterators`, `oxide_builtins_json`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_builtins_string`, `oxide_builtins_temporal`, `oxide_builtins_typed_arrays`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types`)

## Responsibilities and boundaries

- Implements ECMAScript built-in objects, prototypes, and global functions as native Rust
  functions generic over `VmHost`.
- Covers core objects (`Object`, `Function`, `Array`, `String`, `Number`, `Boolean`, `Math`,
  `Date`, `RegExp`, `JSON`, `Error`, `Symbol`, `BigInt`), collections (`Map`, `Set`,
  `WeakMap`, `WeakSet`, `WeakRef`), and iterators.
- Covers binary data and concurrency surfaces: `TypedArray`, `ArrayBuffer`,
  `SharedArrayBuffer`, `DataView`, `Atomics`, and structured clone helpers.
- Covers `Temporal` and an `Intl` skeleton, plus browser-style host features implemented in
  this crate: `Event`, `MessageEvent`, `ErrorEvent`, `CustomEvent`, `EventTarget`,
  `MessageChannel`/`MessagePort`, `BroadcastChannel`, and cross-realm `MessageValue`.
- Provides global functions (`eval`, `console`, URI functions, `isNaN`/`isFinite`,
  `structuredClone`) and `DisposableStack`/`AsyncDisposableStack` support.
- Leaves unsupported features as stubs that throw `TypeError`; `Proxy` and `WeakMap` are
  implemented rather than stubs.
- Does not own the VM, global object layout, GC tables, or module resolution. Registration and
  lifetime management live in `oxide_vm` and `oxide_kernel`.

## Key entry points and types

- Module families in `crates/oxide_builtins/src/`: `object`, `function`, `array`,
  `string`, `number`, `math`, `bigint`, `boolean`, `date`, `regexp`, `json`, `error`,
  `symbol`, `map`, `set`, `weak_map`, `weak_set`, `proxy`, `reflect`, `iterator`,
  `typed_array`, `array_buffer`, `data_view`, `atomics`, `temporal`, `intl`,
  `disposable_stack`, `module`, `structured_clone`, `global`, `eval`, and `console`.
- Event and host modules: `event`, `event_target`, `message_channel`, `broadcast_channel`,
  and `message_value`. Payload boxes expose GC edge, size, and drop hooks for native state.
- Native function convention: functions accept `(host: &mut H, args: &[u8])` where
  `H: VmHost` and return `NativeResult`; the argument slice and register convention are
  shared with the VM call path.
- `MessageValue` (`src/message_value.rs`): `detach_message` and `rehydrate_message` convert
  values into a `Send` intermediate form for worker and cross-thread delivery.
- `ta_codec` (`src/ta_codec.rs`): base64 and hex codec state machines for TypedArray
  extensions.
- `stubs` (`src/stubs.rs`): placeholder native functions for architecture-deferred features
  that throw `TypeError`.

## Internal data flow

1. `oxide_vm::bindings` allocates or obtains `BuiltinWorld` objects and installs constructors,
   prototype methods, getters, and accessors on each session's global object. Built-in
   modules supply the native function pointers and property names; the binding layer owns
   the installation and selective rebinding after session reset.
2. A JavaScript call reaches a native function through VM dispatch. The native function reads
   arguments with `VmHost`, performs property or allocation operations through the same
   trait, and returns a `NativeResult`. A thrown value becomes a VM exception slot; a tail
   call re-enters dispatch without an extra Rust frame.
3. Property-heavy built-ins use `VmHost` property keys, shapes, and inline-cache-friendly
   accessors; coercion and comparison helpers come from `oxide_runtime_api` so built-ins and
   the VM share one behavior.
4. Event listeners are registered through `VmHost` event-target methods into per-realm
   registries owned by the VM; built-in `EventTarget` methods only validate arguments and
   drive registration and dispatch. Payload boxes for `Event`, message ports, broadcast
   channels, and collections expose edges to session GC and release native state on drop.
5. Cross-thread worker messages detach object graphs into `MessageValue`, carry them through
   channels, and rehydrate them in the target realm; `structured_clone` shares the same
   graph-traversal and identity-preservation machinery.
6. `Temporal` and `Intl` modules register namespace objects and constructor/prototype pairs
   through the same binding path as core objects; the `Intl` implementation is an initial
   skeleton rather than full locale data support.

## Contracts and invariants

- **No VM crate dependency.** `oxide_builtins` compiles against `VmHost` and neutral types
  only; `oxide_vm` is a dev-dependency for integration tests, preventing a crate cycle.
- **Generic single implementation.** Native functions operate on any `H: VmHost`; the
  production VM monomorphizes them and observes the same behavior as test hosts.
- **NativeResult discipline.** Native functions return values, thrown JavaScript values, or
  tail calls only; Rust panics are not the error channel for JavaScript exceptions.
- **Shared coercion.** Number/string conversions, equality, relational comparison, and
  BigInt helpers come from `oxide_runtime_api`; built-ins must not fork conversion rules.
- **Payload ownership.** Native payload boxes and weak-reference entries register their GC
  edges and drop hooks with the session VM; clean session reset must not leak or double-free
  boxed state.
- **Unsupported features.** Stub families return a `TypeError` rather than silently
  succeeding; `WeakSet`, `WeakRef`, and `FinalizationRegistry` remain stubbed in the current
  tree.
- **Argument and result convention.** Built-in functions receive indexed arguments through
  `VmHost` and must not assume a fixed Rust slice length for JavaScript callers.

## Module relationships

- [generated/deps.md](./generated/deps.md) places `oxide_builtins` at layer 4 with normal
  dependencies on `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, and `oxide_types`.
- Its only normal reverse dependency is `oxide_vm`; the binding layer installs built-in
  worlds and dispatches native calls into this crate.
- `oxide_kernel` owns `BuiltinWorld` storage, built-in ids, and selective rebuild; this crate
  supplies construction functions and native method implementations.
- `oxide_runtime_api` supplies `VmHost`, `NativeResult`, event-target types, and coercion;
  `oxide_types` supplies values, objects, shapes, strings, and native box hooks.
- Tests use `oxide_compiler`, `oxide_parser`, and `oxide_vm` as dev-dependencies to compile
  and execute JavaScript programs against real built-ins.

## Change points and verification

- Adding a built-in object or method requires implementing the native function, wiring its
  prototype/global slots in the binding layer, updating `BuiltinId`/`BuiltinWorld` slots when
  persistent storage is needed, and adding behavioral tests.
- Changing coercion or property semantics requires checking both this crate and
  `oxide_runtime_api`/`oxide_vm` consumers; keep shared helpers as the single source.
- Adding event, worker, or message-channel state requires matching GC edge/size/drop hooks in
  the payload box, VM registry registration, and session teardown tests.
- Changing `MessageValue` or structured clone requires updating detach/rehydrate paths,
  worker transport, and cross-realm value tests.
- Verify with `cargo nextest run -p oxide_builtins`; run `oxide_vm` integration tests for
  binding, GC, and dispatch changes.

## Known gaps

- `Intl` is a skeleton namespace and constructor/prototype set; full locale-sensitive data and
  formatting are not implemented here.
- `WeakSet`, `WeakRef`, and `FinalizationRegistry` are placeholder implementations that throw
  `TypeError`; `Proxy` and `WeakMap` are real implementations.
- `Temporal` covers the listed type families, but host timezone data and environment behavior
  depend on the embedded tzdb and VM integration rather than this crate alone.
