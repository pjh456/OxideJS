# oxide_props — public-path shell for the VM

`crates/oxide_props` (layer 10; normal dependencies: `oxide_async`, `oxide_kernel`, `oxide_types`)

## Responsibilities and boundaries

- Re-exports the whole VM body: `pub use oxide_async::*` keeps the existing
  `oxide_props::...` paths and macros stable. The VM body (register VM, dispatch, session
  GC, property/IC/proxy subsystems, Promise runtime, and microtask queue) lives in
  `oxide_async`; see [oxide_async.md](./oxide_async.md).
- `oxide_vm` re-exports `oxide_props`, so downstream consumers (`oxide_host`,
  `oxide_builtins`, `oxide_engine`, and the test suites) keep using the `oxide_vm::...`
  path.
- Owns no behavior of its own. It exists to keep the historical `oxide_props::` import
  path working across the 9.x crate splits.

## Key entry points and types

- All public items are re-exports from `oxide_async`: `vm::Vm`, `vm::VmPool`,
  `props_api::PropOps`, `promise::Microtask`, and the rest of the VM surface.

## Contracts

- `oxide_props` must not depend on `oxide_vm`; the shell chain
  `oxide_vm -> oxide_props -> oxide_async` is one-directional.
- PropOps method call sites need `use crate::PropOps` inside the VM crates or
  `use oxide_vm::PropOps` downstream.

## Tests

- No tests of its own; the VM test suites run under `oxide_async` and `oxide_vm`.
