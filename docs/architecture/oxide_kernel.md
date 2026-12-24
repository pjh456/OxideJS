# oxide_kernel — shared runtime kernel and per-session built-in worlds

`crates/oxide_kernel` (layer 2; normal dependencies: `oxide_bytecode`, `oxide_code_cache`, `oxide_log`, `oxide_types`)

## Responsibilities and boundaries

- Provides the shared runtime kernel used by all VMs of one engine or server process:
  configuration, shared forges, a live-VM counter, realm ids, and shared-buffer accounting.
- Owns `KernelCore`, an immutable cross-VM core holding `PermInterner`, `ShapeForge`,
  `CodeForge`, and `PropForge` behind `Arc` handles.
- Owns `KernelSession`, the mutable per-session state containing a `BuiltinWorld`, global
  object, global lexical mirror, and built-in generation snapshot.
- Builds and selectively rebuilds built-in objects by family through `BuiltinDirtySet` and
  `BuiltinSnapshot`, preserving clean object identities.
- Provides cross-thread `SharedArrayBuffer` storage through `SharedBuffer` and a small
  message-queue wrapper over `std::sync::mpsc`.
- Re-exports `oxide_types::string_forge` and module namespace binding sentinels so runtime
  crates share one key and binding vocabulary.
- Does not parse, compile, execute bytecode, expose ECMAScript methods, or own per-VM
  registers, call frames, or session GC tables. Those belong to `oxide_builtins`,
  `oxide_vm`, `oxide_compiler`, and `oxide_runtime_api`.

## Key entry points and types

- `KernelConfig` (`crates/oxide_kernel/src/kernel/config.rs`): pool bounds, interner rebuild
  threshold, execution limits (`max_steps`, `max_alloc_bytes`, `max_call_depth`), session
  GC threshold, cache capacity, and subsystem log levels. Presets are `minimal`,
  `standard`, and `full`; `Default` is `minimal`.
- `KernelCore` (`crates/oxide_kernel/src/kernel/core.rs`): shared state with accessors for
  the four forges, `active_vms`, realm allocation, and shared-buffer bytes. `new` initializes
  logging and shared forges; `note_vm_started`/`note_vm_ended` bracket VM lifetimes.
- `KernelCore::sweep_runner_forges` clears transient shape and property tables only at a
  no-live-VM boundary and only after a size gate; `should_rebuild_perm` returns a suggested
  interner cap when its configured threshold is exceeded.
- `KernelSession` (`crates/oxide_kernel/src/kernel/session.rs`): per-session built-in world,
  global object, and snapshot state. `dirty_since_snapshot` computes dirty built-in
  families; `selective_reset` rebuilds only those families and returns the dirty set.
- `BuiltinWorld`, `BuiltinId`, `BuiltinSnapshot`, and `BuiltinDirtySet`
  (`crates/oxide_kernel/src/builtin/` and `src/kernel/builtin_id.rs`): built-in object
  storage, identity enum, generation snapshot, and family-level dirty bits.
- `ShapeForge` and `PropForge` (`src/shape_forge.rs`, `src/prop_forge.rs`): cross-VM hidden
  class transitions and per-shape property templates; `CodeForge` is re-exported from
  `oxide_code_cache` through `src/code_forge.rs`.
- `SharedBuffer` (`src/shared_buffer.rs`): preallocated cross-thread byte storage with atomic
  operations used by SharedArrayBuffer; `message_queue` (`src/message_queue.rs`) wraps
  channel endpoints with named sender and receiver types.

## Internal data flow

1. `KernelCore::new` installs the process logger, creates the four shared forges from
   configuration, initializes the active-VM and realm counters, and stores kernel config in
   an `Arc<KernelCore>`.
2. A VM or engine borrows the core and creates a `KernelSession`. Session creation constructs
   a `BuiltinWorld`, builds the global object, installs standard prototypes and constants,
   and records the initial `BuiltinSnapshot`.
3. Built-in operations read shared interned keys and shapes through `KernelCore`, while
   session objects and prototypes stay in the VM's `Realm`. `Vm` reports start and end of its
   lifetime through `KernelCore::note_vm_started` and `note_vm_ended`.
4. When a session mutates built-in objects or global bindings, generation counters change.
   `dirty_since_snapshot` maps those changes to `BuiltinDirtySet`; `selective_reset`
   releases replaced families and rebuilds only dirty ones while reusing clean prototypes.
5. `ShapeForge` hash-conses `(parent shape, interned property name)` transitions; `PropForge`
   caches per-shape property slots. A host may call `sweep_runner_forges` or rebuild the
   entire kernel only when `active_vms == 0`, because live VMs hold raw references into
   forge storage.
6. `SharedBuffer` construction reserves its declared maximum capacity, tracks live length
   atomically, and accounts that capacity in `KernelCore`; dropping it subtracts the same
   amount.

## Contracts and invariants

- **Shared state is append-only while VMs are live.** Forge entries are not reclaimed in
  place. Transient shape or property clearing and whole-kernel rebuilds require no live VMs,
  enforced by `active_vms` checks and debug assertions.
- **Realm limit.** Each kernel lifetime allocates at most 512 realm ids; exceeding the limit
  trips a debug assertion. Long-running hosts must rebuild the kernel between batches.
- **Session isolation.** Global objects, built-in worlds, and session GC state belong to one
  `KernelSession`; separate VMs never share mutable JavaScript global state.
- **Family-level rebuild.** `BuiltinDirtySet` is the single partition of built-in families;
  rebuilding one family must not invalidate clean families or duplicate registry entries.
- **Logging ownership.** `KernelCore::new` initializes `oxide_log` from `KernelConfig` and
  `OXIDE_LOG_FILE`; other crates emit through named macros and do not initialize a global
  subscriber.
- **Buffer accounting.** `SharedBuffer` capacity is fixed at creation and reflected in
  `KernelCore::shared_buffer_bytes` until the buffer is dropped.
- **No VM dependency.** `oxide_kernel` does not depend on `oxide_vm`; VM state enters only
  through explicit guards, session values, and host callbacks.

## Module relationships

- [generated/deps.md](./generated/deps.md) places `oxide_kernel` at layer 2 with normal
  dependencies on `oxide_bytecode`, `oxide_code_cache`, `oxide_log`, and `oxide_types`.
- Normal dependents are `oxide_builtins`, `oxide_cli`, `oxide_engine`, `oxide_runtime_api`,
  `oxide_test262`, and `oxide_vm`.
- `oxide_vm` owns per-VM realms and session GC, calls `KernelSession` reset paths, and
  installs `BuiltinWorld` contents through `oxide_vm::bindings`.
- `oxide_builtins` reads shared keys, shapes, built-in prototypes, and global objects through
  `VmHost`; it does not touch kernel internals directly.
- `oxide_engine` constructs `KernelCore` and `VmPool` from `KernelConfig`; `oxide_cli` and
  `oxide_test262` choose presets and logging options.

## Change points and verification

- Adding a built-in family requires updating `BuiltinId`, `BuiltinDirtySet`, the dirty
  snapshot logic, `BuiltinWorld` construction, and VM rebinding paths together.
- Changing forge semantics requires auditing `KernelCore`, `ShapeForge`, `PropForge`,
  `CodeForge`, `oxide_vm` property access, and `oxide_ir`/`oxide_emit` shape consumers.
- Changing kernel configuration requires updating presets, engine/server construction, and
  tests that depend on pool bounds, execution limits, GC thresholds, or cache capacity.
- Changing realm or active-VM rules requires auditing `Vm::new`, `Vm` drop, pool reuse,
  server worker batches, and test262 `KERNEL_BATCH` handling.
- Verify with `cargo nextest run -p oxide_kernel`; run downstream VM and built-in tests when
  changing shared tables or rebuild paths.

## Known gaps

- Kernel rebuild and transient forge sweeping are host responsibilities; the crate exposes
  checks and guards but does not automatically rebuild a live engine's kernel.
- The realm counter's 512 limit is a debug assertion; release builds wrap rather than return
  an allocation error.
