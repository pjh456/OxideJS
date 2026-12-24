# ADR 0001: Register-based bytecode VM

## Status

Accepted

## Context

OxideJS compiles JavaScript through an oxc parser, an AST-to-IR emitter, IR
optimization passes, and lowering to a shared bytecode format executed by a
virtual machine. Compiler passes and the VM must agree on instruction
operands, register effects, and side effects without sharing runtime state.
Execution is interpreted from bytecode; there is no JIT tier.

## Decision

The engine uses a register-based bytecode VM and a staged compiler pipeline.
`oxide_bytecode` owns the opcode table, the 4-byte `Instr` word with opcode,
`rd`, `a`, and `b` fields, extension-word widths, and `CompiledModule`.
`oxide_ir::contract` owns def/use and purity rules derived from opcode
metadata, and analysis passes consume that contract. The compiler sequences
folding, optional DCE, CFG, liveness, precise DCE, register allocation,
call-window encoding, lowering, and flattening.

Each `Vm` has a fixed 256-entry `JsValue` register file. Lowering and
allocation bound ordinary registers at slot 253, slot 254 carries `this`, and
slot 255 carries `new.target`. Lowering rejects oversized constant pools and
register counts, and `flatten_submodules` assigns global `flat_id` values.

## Consequences

- Positive: a compact, portable instruction format; one opcode contract shared
  by compiler passes and dispatch; deterministic bytecode for caching and
  conformance tests.
- Negative and costs: interpretation is slower than native code because no JIT
  exists; changing instruction packing, opcode values, or extension layouts is
  a breaking bytecode ABI change across many crates; hand-built bytecode is
  not fully verified at load time, so the VM relies on compiler-side analysis.

## References

- [oxide_bytecode](../architecture/oxide_bytecode.md)
- [oxide_ir](../architecture/oxide_ir.md)
- [oxide_vm](../architecture/oxide_vm.md)
- [Glossary](../GLOSSARY.md)
