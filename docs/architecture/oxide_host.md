# oxide_host — worker-thread runtime

`crates/oxide_host` (layer 12; normal dependencies: `oxide_builtins_host`, `oxide_builtins_primitives`, `oxide_bytecode`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types`, `oxide_vm`)

## Responsibilities and boundaries

- Owns the worker event loop: one OS thread per worker, each with a dedicated `Vm` in a
  fresh realm that compiles and runs the worker script, then polls
  `recv_timeout(100ms)` for messages, errors, shutdown signals, and timeout disconnects.
- Owns the message channels: main thread to worker carries `WorkerMail` (data, error,
  shutdown); worker to main thread carries `WorkerOutMail` (data, error). Cross-thread
  messages travel as `MessageValue`, a Send intermediate representation; `JsValue` never
  crosses threads.
- Installs the Worker global names: `bind_worker` uses the host-object hook table to add
  the Worker constructor (box-allocated, no `BuiltinWorld` slot), prototype methods, and
  self-side methods.
- Provides the Worker spec registration: `worker_builtin_specs()` supplies the Worker
  family (constructor, postMessage/terminate, on* accessors, plus MessageChannel and
  BroadcastChannel on* accessors); the engine appends them to the process-level registry.
- Delivers main-thread events: `deliver_worker_messages` drains each worker channel and
  rehydrates the data side into the main realm for `dispatchEvent`; the error side
  delivers to `onerror`.
- Does not own the VM, the pool, or built-in object implementation; `oxide_vm` keeps only
  the injection slot (`HostWorkerSlot`), the handle type (`WorkerHandle`), and the
  registry fields. `oxide_engine` injects this crate through the `host` feature, which is
  on by default.

## Key entry points and types

- `worker::spawn_worker`, `worker_post_message`, `worker_terminate`,
  `poll_worker_messages`, `deliver_worker_messages`, `cleanup_disconnected_workers`, and
  `shutdown_workers`: the worker lifecycle entry points, composed into `HostWorkerSlot`
  through `host_worker_slot()` and injected into the `Vm`.
- `worker::deliver_self_message`: worker-side message delivery (rehydrate into the worker
  realm, deliver to the worker global).
- `bindings`: Worker native functions (constructor, prototype methods, self side,
  importScripts) and thread-locals (worker output channel, self-shutdown flag, name,
  location).
- `bind_worker::bind_worker`: Worker constructor and global-slot binding, idempotent
  through a `lookup_position` guard.

## Internal data flow

`Engine::new` registers the Worker specs and host hooks; at `Vm` construction the binding
layer runs `bind_worker` through the hook table; JS `new Worker(url)` reads the file,
spawns the thread, builds the Worker object, and registers it as a GC root; the
main-thread event loop (CLI) polls `deliver_worker_messages` for delivery; `Drop for Vm`
shuts all workers down and joins them through the injected slot.

## Contracts

- Dependency direction: `oxide_host` depends on `oxide_vm`, `oxide_runtime_api`,
  `oxide_kernel`, and `oxide_types`; `oxide_vm` does not depend on this crate
  (dev-dependency aside).
- With the `host` feature off, `oxide_vm` has no registry fields, no Drop shutdown, and
  no Worker globals; `oxide_engine` appends no specs, registers no hooks, and injects no
  slot.
- Worker threads are joined before the `Vm` drops (Drop shuts down through the injected
  slot, preventing thread leaks).
- Worker objects are GC roots (the `worker_objects` registry, traversed in the oxide_vm
  GC hooks). The dirty-rebind path reuses the Worker constructor idempotently through the
  `lookup_position` guard.

## Tests

- Worker suites run under `oxide_vm` (event, message, broadcast, structured, disposable,
  and worker tests) and `oxide_engine`; the host crate itself carries a small suite.
