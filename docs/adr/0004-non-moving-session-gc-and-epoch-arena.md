# ADR 0004: Non-moving session GC and epoch bump arena

## Status

Accepted

## Context

Each VM allocates session-owned objects, strings, BigInts, upvalue cells, and
native payload boxes whose raw addresses appear in `JsValue` words, native
payloads, and active frames. Moving survivors would invalidate those
addresses. Native built-ins can hold raw pointers across allocations, so
collection must not run while native call frames are active.

## Decision

`oxide_vm::session_gc::SessionGc` is an in-place mark-sweep collector for
session objects and strings. It marks from VM roots, active frames, suspension
state, global and built-in worlds, and native payload edges, then sweeps dead
entries without moving survivors. Native payloads expose edges, size, and drop
hooks. Collection runs only at top-level instruction boundaries when
`native_call_depth == 0`; reset, idle, and forge paths collect outside dispatch.

Run-scoped memory uses `oxide_types::mem::Epoch`, which wraps a `bumpalo::Bump`
with an epoch id. `Epoch::reset` swaps in a fresh arena, returns old chunks to
the allocator, and increments the id so stale arena pointers can be detected in
debug builds. `P<T>` is an `Arc`-backed pointer for values that survive resets.

## Consequences

- Positive: surviving objects and strings keep stable addresses; collection
  frees dead session state without relocating live graphs; epoch reset returns
  whole temporary arenas at once and provides a stale-pointer check.
- Negative and costs: mark-sweep without compaction cannot defragment the
  session heap, so fragmentation can exceed live data; collection at safe
  points adds rooting rules for native code, and an unrooted pointer can
  become a use-after-free; epoch reset invalidates every old arena pointer,
  and stale-pointer detection is a debug assertion, not a release guarantee.

## References

- [oxide_vm](../architecture/oxide_vm.md)
- [oxide_types](../architecture/oxide_types.md)
- [Glossary](../GLOSSARY.md)
