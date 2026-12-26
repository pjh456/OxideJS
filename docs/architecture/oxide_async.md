# oxide_async — register VM body: dispatch, session GC, properties, and Promise runtime

`crates/oxide_async` (layer 9; normal dependencies: `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_iterators`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_builtins_string`, `oxide_builtins_typed_arrays`, `oxide_bytecode`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types`)

## Responsibilities and boundaries

- Executes compiled bytecode: `Vm::run` and `Vm::run_tla` (`crates/oxide_async/src/vm_runtime.rs`)
  load a compiled module and drive the dispatch main loop; `full_reset` (`src/vm_support.rs`)
  performs the full isolation reset used when a pool recycles a VM.
- Owns the instruction dispatch loop (`src/vm/dispatch_loop.rs`), per-category processors in
  `src/dispatch/`, property dispatch in `src/property.rs`, and call/control-flow and
  miscellaneous handlers in `src/vm_dispatch_ctrl.rs` and `src/vm_dispatch_misc.rs`.
- Owns the property subsystem: key derivation and resolution in `src/props.rs`, ordinary
  get/set and defineProperty in `src/vm_props.rs`, IC bytecode-stream access in
  `src/ic_helper.rs`, proxy GC wiring and trap dispatch in `src/proxy.rs`. The `PropOps`
  trait (`src/props_api.rs`) is the VM property-operation interface with a single
  implementation block in `src/prop_ops.rs`.
- Owns object memory and GC: session-level in-place mark-sweep in `src/session_gc.rs`
  (objects, strings, BigInts, upvalue cells); execution-time collection safe-point gating
  in `src/vm/gc_hooks.rs`.
- Owns Promise and microtask runtime in `src/promise/` (constructors, reaction/then chains,
  settlement, aggregate static methods, microtask drain, and GC edges). The state-box and
  microtask types live in `oxide_types::promise`.
- Owns the async and suspension runtime: generators (`src/generator.rs`), async functions
  (`src/async_func.rs`), async generators (`src/async_generator.rs`),
  AsyncFromSyncIterator (`src/async_from_sync.rs`), `disposeAsync`
  (`src/async_disposable.rs`), the Atomics.waitAsync waiter core (`src/atomics.rs`), and the
  shared suspended-frame snapshot `SuspendedFrame` (`src/suspended.rs`).
- Installs built-in natives onto the global in `src/bindings/`, with session creation
  (`init_kernel_builtins`) and dirty rebind (`rebind_dirty_builtins`) timing;
  `src/test262_host.rs` provides the `$262` host object.
- Owns VM reuse in `src/vm_pool.rs`: `VmPool` and `VmGuard` (RAII borrow, dirty drop) plus
  the shareable `PoolCounters`.
- Does not own parsing, IR generation, optimization, built-in implementations, or worker
  threads; it consumes compiled modules, built-in specs through the nested
  `oxide_builtins_*` crates, and host behavior through `oxide_host`.

## Key entry points and types

- `vm::Vm` (`src/vm/mod.rs`): the 256-slot register file and execution state; fields and
  inherent methods are public. Slot 254 is `this`, 255 is `new.target`, and native
  synchronous arguments occupy 0..253.
- `vm::VmPool` and `vm::VmGuard` (`src/vm_pool.rs`): pooled VMs with condvar-based borrow;
  `spawn` reuses an idle VM, grows to `max_size`, or blocks; a dirty VM is dropped and
  replaced.
- `vm::vmhost::VmHostImpl` (`src/vm/vmhost.rs`): the `impl VmHost for Vm` block that breaks
  the built-ins/VM dependency cycle.
- `props_api::PropOps`: the property-operation trait; `props_api::SetContract`: the
  three-boolean write-path contract.
- `promise::Microtask` and `promise::PromiseState`: microtask and state-box types, with the
  bodies in `oxide_types::promise`. Promise entry points hang off `Vm` through the
  `oxide_types::promise::PromiseVmExt` trait (init, perform_then, drain, capability, settle)
  to avoid an `oxide_props`/`oxide_async` package-level cycle.
- `session_gc`: session-level mark-sweep entry points for objects, strings, BigInts, and
  upvalue cells.
- `ic_helper::VIRTUAL_LENGTH_SLOT`: the array virtual-length IC marker slot.

## Contracts

- `oxide_props` is a public-path shell: `pub use oxide_async::*` keeps existing
  `oxide_props::...` paths and macros stable; `oxide_vm` re-exports `oxide_props`, and
  downstream consumers use the `oxide_vm` path.
- `oxide_async` must not depend on `oxide_vm` or on the `oxide_builtins` umbrella crate;
  the shell chain `oxide_vm -> oxide_props -> oxide_async` is one-directional.
- PropOps method call sites need `use crate::PropOps` inside the crate or
  `use oxide_vm::PropOps` downstream.
- Built-in natives are supplied through the nested `oxide_builtins_*` crates and
  `oxide_runtime_api`; the VM never links the umbrella built-ins crate.

## Tests

- `tests/async_suite` is the main async suite; `promise_tests.rs` and
  `generator_gc_tests.rs` are single-file tests, and `support/` holds shared helpers.
  The remaining 12 suites live under `crates/oxide_vm/tests/`.
