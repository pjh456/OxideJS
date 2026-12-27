# oxide_heap — session heap, GC state, and execution-state boxes

`crates/oxide_heap` owns the session heap abstraction, mark-sweep garbage collection, and shared execution-state structures. It must not depend on `oxide_vm` or `oxide_async`. See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities

- `heap::Heap` (`crates/oxide_heap/src/heap.rs`) defines the session allocation, accounting, statistics, and per-table sweep surface.
- `gc_state::GcState` stores the four session tables (objects, strings, BigInts, cells), byte accounting, watermarks, and host registry.
- `session_gc::SessionGc` implements mark-sweep collection and per-group root counts; `session_gc::GcDriver` exposes the VM-side collection hooks.
- `frames`, `suspended`, `state`, and `async_pend` hold call frames, iterator states, completion records, generator/async state boxes, and pending async disposal.
- `native_box_dispatch` classifies the 24 native box families and supplies object/string/cell edge functions for marking.

## Key entry points

- `Heap`, `GcState`, `SessionGc`, `GcDriver`, `RootGroup`.
- `SuspendedFrame`, `CallFrame`, `FrameArgs`, `TryHandler`, `Completion`.
- `native_box_dispatch` family table.

## Contracts and invariants

- GC code is generic over `G: GcDriver` or `G: Heap` and does not depend on a concrete VM type.
- Borrow discipline matches the former `oxide_async` implementation: acquire session state for one collection phase, do not hold a borrow across a collection.
- `impl Heap for Vm` and `impl GcDriver for Vm` live in `oxide_async`; `oxide_async` re-exports this crate to preserve existing paths.
- The `host` feature forwards to the corresponding feature on this crate and enables worker root groups.
- Verify changes with `cargo nextest run -p oxide_heap` and `oxide_async` GC tests.
