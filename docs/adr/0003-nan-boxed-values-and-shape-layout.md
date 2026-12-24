# ADR 0003: NaN-boxed values and shape-based object layout

## Status

Accepted

## Context

ECMAScript values must pass through registers, stack slots, and property
vectors with cheap copies and fixed size, while ordinary doubles keep their
IEEE-754 behavior. Objects are dynamic: instances share property layouts,
property access is hot, and raw pointers held by the runtime require stable
object addresses.

## Decision

`oxide_types::JsValue` is a `repr(transparent)` 64-bit `Copy` word. Doubles
keep their IEEE-754 bits, with NaN normalized to a quiet NaN outside the
tagged range. Other values use the `0xFFF8` prefix, a 3-bit tag for integer,
boolean, null, undefined, object, string, symbol, or BigInt, and a payload.
Object, string, and BigInt payloads are 48-bit pointers.

`JsObject` has a fixed 136-byte layout: a header holding a 24-bit shape id,
flags, type tag, prototype, and generation, with property vectors and native
payloads behind heap pointers. Shapes are parent-linked hidden classes keyed
by interned property-name ids. `ShapeForge` hash-conses transitions and
`PropForge` caches per-shape property templates. Inline caches hold four
shape-and-slot entries in extension words. Strings are address-stable.

## Consequences

- Positive: values fit in one machine word and copy cheaply; shared shapes and
  templates speed property access; stable addresses simplify non-moving GC.
- Negative and costs: 48-bit pointer fit is checked by debug assertions, so
  release builds depend on heap addresses staying in range; shapes and
  interned keys are append-only and need a kernel boundary to reclaim;
  changing value tags, header bits, or property storage touches many crates,
  and raw object writers leave ownership and policy to callers.

## References

- [oxide_types](../architecture/oxide_types.md)
- [oxide_kernel](../architecture/oxide_kernel.md)
- [Glossary](../GLOSSARY.md)
