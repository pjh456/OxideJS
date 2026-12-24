# ADR 0002: Shared kernel with per-VM sessions

## Status

Accepted

## Context

Multiple VMs in one engine or server process must reuse compiled modules,
interned names, shapes, and property templates. Mutable JavaScript state must
stay session isolated, kernel tables must not be reclaimed while VMs hold raw
references, and built-ins must not depend on `oxide_vm`.

## Decision

One `KernelCore` is shared through `Arc` by all VMs of an engine or server
process. It holds configuration, the four shared forges (`PermInterner`,
`ShapeForge`, `CodeForge`, `PropForge`), an `active_vms` counter, realm-id
allocation, and shared-buffer accounting. Forge tables are append-only while
VMs are live; sweeping or rebuilding them requires `active_vms == 0`.

Each VM owns a `Realm` with a `KernelSession`, session GC state, realm symbols,
and prototype slots. `KernelSession` holds the mutable `BuiltinWorld`, global
object, global lexical mirror, and `BuiltinSnapshot`. Full and selective reset
rebuild only dirty built-in families while preserving clean identities.
Built-ins use `VmHost`; a kernel lifetime allows 512 realm ids.

## Consequences

- Positive: bytecode, interned keys, shapes, and templates are shared across
  VMs; globals and built-ins stay session local; pooling reuses VMs cheaply.
- Negative and costs: a kernel lifetime is capped at 512 realm ids, enforced by
  a debug assertion while release builds wrap; rebuild and forge sweeping are
  host responsibilities; VMs are not `Send`, so each worker owns its pool.

## References

- [oxide_kernel](../architecture/oxide_kernel.md)
- [oxide_vm](../architecture/oxide_vm.md)
- [oxide_runtime_api](../architecture/oxide_runtime_api.md)
- [Glossary](../GLOSSARY.md)
