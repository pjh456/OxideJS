# oxide_runtime_api — host interface between built-ins and the VM

`crates/oxide_runtime_api` (layer 3; normal dependencies: `oxide_bytecode`, `oxide_kernel`, `oxide_log`, `oxide_types`)

## Responsibilities and boundaries

- Defines `VmHost`, the capability trait through which native built-ins allocate objects and
  strings, access properties, call JavaScript functions, manage exceptions, and query VM
  state.
- Defines the dynamic compilation boundary: `CompilerService` produces compiled modules for
  `eval`, the `Function` constructor, and modules, while `ModuleSourceLoader` resolves
  module dependencies.
- Provides shared ECMAScript coercion, conversion, equality, comparison, and number/string
  formatting helpers used by built-ins, the VM, and constant folding.
- Defines `NativeResult`, the three-state return value for native functions: value, thrown
  value, or tail call.
- Defines event-target listener registry data types used by the `VmHost` callbacks and
  built-ins.
- Does not implement JavaScript built-ins, VM dispatch, object allocation, or session state.
  `Vm` implements `VmHost`; `oxide_builtins` consumes it.

## Key entry points and types

- `VmHost` (`crates/oxide_runtime_api/src/host.rs`): a flat, generic trait (not object-safe)
  covering register access, native argument overflow, object and string allocation, BigInt
  values, access to kernel forges and session prototypes, property lookup and definition,
  calls and construction, exception state, dynamic compilation, symbols, Atomics waiters,
  event-target registration, and BroadcastChannel state.
- `ProtoKind` and `ShapeNode` (`src/host.rs`): neutral views into session built-in prototype
  slots and shape-forge node fields, avoiding concrete cross-crate type dependencies.
- `NativeResult` (`src/native_result.rs`): `Ok(JsValue)`, `Err(JsValue)`, or `TailCall` with
  the target and argument payload.
- `CompilerService` and `ModuleSourceLoader` (`src/compiler_service.rs`): object-safe traits
  used through `Arc<dyn CompilerService>` by the VM for dynamic script, eval, and module
  compilation; loader methods resolve module sources for compilation.
- `EvalCallForm` and `ModuleEvalState` (`src/host.rs`): eval call-form and module evaluation
  state exchanged between the VM and built-ins.
- `EventTargetState` and `ListenerEntry` (`src/event_target.rs`): per-target listener registry
  records passed through `VmHost`.
- `coercion` exports (`src/coercion.rs`): fast and full paths for `ToNumber`, `ToString`,
  `ToBoolean`, `ToInt32`, `ToUint32`, `ToLength`, `ToPrimitive`, `to_bigint`, object
  conversion, abstract and strict equality, `SameValue`, `SameValueZero`, relational
  comparison, BigInt conversion, and string concatenation helpers.

## Internal data flow

1. A built-in native function is written generically as `fn<H: VmHost>(host: &mut H, args: &[u8]) -> NativeResult`.
   It reads arguments through `native_arg_count` and `native_arg_at`, allocates values and
   objects through `alloc_object` and string constructors, performs property operations
   through `VmHost`, and returns a result or throws through `NativeResult::Err`.
2. `Vm` implements `VmHost` directly. Monomorphization over `H = Vm` lets built-in calls
   inline into VM helpers while keeping `oxide_builtins` free of a normal dependency on
   `oxide_vm`.
3. Dynamic compilation requests from the VM go through `CompilerService`. The engine or VM
   pool injects a service (`DefaultCompilerService` in production); a standalone VM without
   injection uses a stub service that reports errors. Module compilation adapts the runtime
   loader to the emitter's loader inside `oxide_compiler`.
4. Coercion helpers in this crate are shared by built-ins, VM coercion paths, and
   `oxide_fold`. They convert values through `VmHost` allocation and string APIs so runtime
   and compile-time folding agree on primitive conversions.
5. Event-target registration and lookup use `ListenerEntry` and `EventTargetState` records
   passed through `VmHost`; the VM stores the actual per-realm registry and performs GC weak
   marking, while built-ins call the trait methods.

## Contracts and invariants

- **Dependency direction.** `oxide_builtins` depends on `oxide_runtime_api`; it never depends
  normally on `oxide_vm`. `Vm` is the production implementer of `VmHost`.
- **Three-state native return.** A native function reports either a completion value, a
  thrown JavaScript value, or a tail call; callers must not use exceptions as Rust panics.
- **Error values.** JavaScript-visible errors cross the trait as `JsValue` errors or
  `Result` values where the operation can fail; host methods preserve the distinction
  between a thrown value and a successful `undefined`.
- **Shared coercion.** Equality, comparison, `ToPrimitive`, `ToNumber`, `ToString`, and
  `ToBigInt` helpers are the single implementation for built-ins and compiler folding. Fast
  paths must agree with `_full` paths on observable results.
- **Object safety split.** `VmHost` is intentionally generic for inlining; `CompilerService`
  and `ModuleSourceLoader` are object-safe because they are stored as `Arc<dyn ...>` across
  threads.
- **Loader adaptation.** The runtime `ModuleSourceLoader` trait is narrower than the
  emission loader; `oxide_compiler` bridges the two in `DefaultCompilerService`.
- **No storage ownership.** `ListenerEntry`, `EventTargetState`, and `ShapeNode` are data
  projections; the VM or kernel owns the underlying tables and lifetimes.

## Module relationships

- [generated/deps.md](./generated/deps.md) places `oxide_runtime_api` at layer 3 with normal
  dependencies on `oxide_bytecode`, `oxide_kernel`, `oxide_log`, and `oxide_types`.
- Normal dependents are `oxide_builtins`, `oxide_compiler`, `oxide_emit`, `oxide_fold`, and
  `oxide_vm`.
- `oxide_builtins` is written against `VmHost`; `oxide_vm` implements the trait and exposes
  it to native functions.
- `oxide_compiler` implements `CompilerService` and adapts `ModuleSourceLoader`;
  `oxide_emit` and `oxide_fold` use coercion helpers for literal evaluation and folding.
- `oxide_kernel` supplies built-in worlds, shared forges, and `KernelCore` values referenced
  by host methods.

## Change points and verification

- Adding a `VmHost` capability requires implementing it on `Vm`, adding any neutral view
  types here, and updating built-in callers; keep `oxide_builtins` independent of concrete
  VM types.
- Changing coercion behavior requires checking both built-in callers and `oxide_fold`
  constant folding, because compile-time and runtime results must agree.
- Changing `CompilerService` or `ModuleSourceLoader` requires updating
  `DefaultCompilerService`, `EmitLoaderAdapter`, engine module loaders, and dynamic eval
  call sites.
- Changing `NativeResult` requires updating VM call dispatch, tail-call handling, and all
  native built-in returns.
- Verify with `cargo nextest run -p oxide_runtime_api`; run `oxide_builtins` and `oxide_vm`
  tests when changing the trait or coercion semantics.

## Known gaps

- `VmHost` is a large flat trait: adding capabilities touches many built-in call sites and
  the VM implementation even when only one subsystem needs the method.
- The runtime and emission module-loader traits remain distinct; the adapter currently
  forwards JS module kinds only, while the engine's disk loader handles data-kind mapping.
