# oxide_vm — register-based bytecode virtual machine and session runtime

`crates/oxide_vm` (layer 11; normal dependencies: `oxide_async`, `oxide_props`)

The VM body lives in `oxide_async` (see [oxide_async.md](./oxide_async.md)). `oxide_vm` is
a public-path shell: it re-exports `oxide_props`, which re-exports `oxide_async`. All
`src/` paths below are under `crates/oxide_async/src/`.

## Responsibilities and boundaries

- Executes `CompiledModule` bytecode on a fixed 256-slot register file, with call frames,
  operand and spill stacks, exception unwinding, and microtask draining.
- Owns the per-VM runtime realm: `KernelSession`, session GC bookkeeping, realm-local
  symbols, and intrinsic prototype slots.
- Implements session-level in-place mark-sweep GC for session objects and strings, including
  write-barrier/safe-point integration and native payload tracing.
- Implements `VmHost` for `oxide_builtins`, manages native function binding, and supplies the
  compiled-module dispatch loop, inline-cache helpers, and property resolution.
- Provides suspendable execution machinery for generators, async functions, async
  generators, Promises, top-level await, and `AsyncDisposableStack`.
- Provides reusable `Vm` instances through `VmPool`/`VmGuard`, worker-thread runtime
  support, event delivery, and the minimal test262 `$262` host object.
- Does not parse or compile source, implement ECMAScript built-in methods, or own process-wide
  shared caches or built-in world construction. Those belong to parser/compiler crates,
  `oxide_builtins`, and `oxide_kernel`.

## Key entry points and types

- `Vm` (`crates/oxide_vm/src/vm/mod.rs`): execution state with register file, call frames,
  operand/spill stacks, active bytecode table, microtask queue, compiler service handle, and
  realm state. `Vm::run` compiles/loads and executes a module; `Vm::run_tla` drives top-level
  await modules; `Vm::full_reset` resets a pooled VM for reuse.
- `Realm` (`src/realm.rs`): per-VM combination of `KernelSession`, session GC state, realm
  symbols, and built-in prototype slots.
- `SessionGc` (`src/session_gc.rs`): in-place mark-sweep collector for session objects,
  strings, BigInts, upvalue cells, and native payload boxes; marks from VM roots and sweeps
  without moving survivors.
- `VmPool`, `VmGuard`, and pool counters (`src/vm_pool.rs`): thread-safe reuse pool sharing
  one `KernelCore`, prewarming `min_pool_size` VMs and discarding dirty or panicking VMs.
- `SuspendedFrame` (`src/suspended.rs`): saved execution snapshot for generator and async
  suspension/resumption.
- `bindings` (`src/bindings/`): installs and selectively rebinds built-in constructors,
  prototypes, global values, and host objects into each session's `BuiltinWorld` and global
  object.
- `CompilerService` injection (`Vm::set_compiler_service`): dynamic script/eval/module
  compilation path; standalone VMs start with a no-op service until injected.
- `promise`, `generator`, `async_func`, `async_generator`, `async_from_sync`,
  `async_disposable`, and `worker` modules: structured concurrency, microtasks, and OS-thread
  worker infrastructure. `test262_host` provides the `$262` object.

## Internal data flow

1. `Engine` or a server worker borrows a `Vm` from `VmPool` or creates a standalone VM with
   an `Arc<KernelCore>`. `Vm::run` loads the `CompiledModule`, resets prior execution state,
   initializes registers and built-in bindings, and enters the dispatch loop.
2. The dispatch loop decodes 4-byte `Instr` words from `oxide_bytecode`, handles extension
   words (including inline-cache slots), enforces step and allocation limits, emits optional
   instruction traces, and checks GC safe points at top-level instruction boundaries.
3. Calls use a frame stack and register windows. Bytecode calls execute synchronously with
   inline frames where safe; native calls dispatch to `oxide_builtins` through `VmHost`,
   using an overflow area for large argument windows. `CALL` variants receive a packed
   live-window bound from register allocation.
4. Property access uses interning and `ShapeForge` transitions through `KernelCore`;
   inline-cache instructions consult and update four-slot caches in extension words and miss
   to ordinary property resolution. Define, delete, prototype, and array-index operations
   share the same key and shape vocabulary.
5. Exceptions unwind through try stacks and catch/finally handlers; uncaught JavaScript
   exceptions become a `String` result at the `Vm::run` boundary. Promise jobs and suspendable
   frames save/restore state through `SuspendedFrame`, and the microtask queue drains before
   execution returns.
6. Session GC marks VM roots, active frames, suspension state, global/builtin worlds, and
   native payload edges. Because sweep is non-moving, object and string addresses in
   `JsValue` stay stable. Dispatch-triggered collection runs only when
   `native_call_depth == 0` so native frames cannot hold uncleared raw pointers.
7. When a `VmGuard` drops, a clean VM passes through `Vm::full_reset` (selective built-in
   reset, rebind, execution state clear) and returns to the pool; a dirty or panicking VM is
   discarded and replaced. Server workers each own a separate `VmPool` sharing one
   `KernelCore`.

## Contracts and invariants

- **Register layout.** A VM has 256 `JsValue` registers. Ordinary values use slots 0 through
  253; slot 254 is `this` and slot 255 is `new.target`. Lowered bytecode and register
  allocation must respect these reserved slots.
- **Session GC non-moving contract.** Surviving objects and strings keep their addresses;
  pointers embedded in `JsValue` and native payloads remain valid across collections. GC
  roots include active frames, register files, suspended frames, built-in worlds, and
  registered native payload edges.
- **Safe-point contract.** Dispatch-triggered collection occurs only at top-level
  instruction boundaries with no active native call; explicit reset/idle paths collect outside
  active dispatch. Native code must not leave unrooted raw pointers across a safe point.
- **Isolation boundary.** Each VM owns its realm and mutable session state; `full_reset`
  reconstructs isolation between pooled requests, and separate processes or test262 worker
  engines do not share a kernel. `Vm`/realm state is not `Send`; workers and test262 use it on
  their owning thread.
- **VM host boundary.** Built-ins reach VM capabilities only through `VmHost`. Dynamic
  compilation reaches the compiler only through `CompilerService`; a VM without an injected
  service rejects dynamic compilation.
- **Bytecode agreement.** Dispatch consumes the same instruction fields, extension widths,
  inline-cache layout, and def/use semantics that `oxide_bytecode` and `oxide_ir::contract`
  define; opcode table changes require matching VM handlers.
- **Error boundary.** Uncaught exceptions and execution-limit failures return `Result<JsValue,
  String>` from `Vm::run`; JavaScript catch/finally and Promise rejection paths stay inside the
  VM runtime.
- **Pool discipline.** Callers must return VMs through `VmGuard`; pool growth is bounded by
  `max_pool_size`, and a panicking or dirty VM must never be reused without reset or discard.

## Module relationships

- [generated/deps.md](./generated/deps.md) places `oxide_vm` at layer 5 with normal
  dependencies on `oxide_builtins`, `oxide_bytecode`, `oxide_kernel`, `oxide_log`,
  `oxide_runtime_api`, and `oxide_types`.
- Normal dependents are `oxide_cli`, `oxide_engine`, and `oxide_test262`.
- `oxide_engine` owns the `KernelCore` and `VmPool`, compiles modules, and executes through
  `VmGuard`; the CLI, test262 runner, and server workers all use that path.
- `oxide_kernel` supplies shared forges, `BuiltinWorld`, `KernelSession`, and realm ids;
  `oxide_builtins` supplies native functions; `oxide_runtime_api` defines their shared host
  and compilation interfaces.
- `oxide_bytecode` defines the instruction and module ABI; `oxide_types` defines values,
  objects, shapes, strings, and errors; `oxide_ir`/`oxide_compiler` own the producer side.

## Change points and verification

- Changing opcode semantics or extension-word layouts requires coordinated updates in
  `oxide_bytecode`, `oxide_ir::contract`, `oxide_emit`, compiler passes, and VM dispatch
  handlers.
- Changing GC roots, safe points, or native payload boxes requires auditing session GC,
  `bindings`, all payload box families, and ASan/GC regression tests.
- Changing register conventions, call windows, or spill behavior requires checking
  `oxide_regalloc`, lowering, call dispatch, native call argument handling, and runtime
  equality tests.
- Changing reset or pool behavior requires verifying `Vm::full_reset`, `VmPool` discard
  policy, server worker isolation, and test262 kernel batching.
- Verify with `cargo nextest run -p oxide_vm`; use focused GC and async tests when changing
  roots, suspension, or microtask behavior. The repository's ASan gate covers GC-sensitive
  changes.

## Known gaps

- There is no JIT tier; execution is interpreted from bytecode only.
- `Vm` and its realm hold thread-affine raw/session state and are not `Send`; cross-thread
  work is isolated through workers, server processes, or separate test262 engines.
- The VM relies on compiler-side analysis for register limits, label validity, and bytecode
  structure; malformed hand-built bytecode is not fully verified at load time.
- `$262` is a minimal test host object, not a full host environment, and browser/Node-specific
  host APIs are outside this crate's scope.
