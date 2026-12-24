# oxide_fold — forward constant propagation and in-place IR folding

`crates/oxide_fold` (layer 4; internal normal dependencies: `oxide_ir`, `oxide_bytecode`, `oxide_runtime_api`, `oxide_types`, `oxide_log`). See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities and boundaries

- Runs constant propagation and constant folding over IR functions. It performs one forward scan per function, keeps a per-virtual-register table of known constants, and rewrites foldable instructions in place.
- Classifies folding into three groups: unary and arithmetic operations rewrite to `LOAD_CONST`; bitwise and comparison operations rewrite to `LOAD_CONST`; logical short-circuit operations rewrite to `MOV`.
- Recursively visits each child in `IRFunction::nested`. Each nested function has its own instruction stream and constant pool, so folding state does not cross function boundaries.
- Reuses the pure coercion helpers in `oxide_runtime_api` (`to_number`, `to_int32`, `to_uint32`, `to_boolean`, `relational_compare`, `abstract_eq_primitives`, and `strict_equality`) so folded values match the runtime operators used by emit and the VM.
- Does not delete instructions, insert instructions, compact instruction streams, or remap `label_pos`.
- Does not build a CFG, compute liveness, perform DCE, or allocate registers.
- Does not set `const_overflow`; when emit already set it, the function-level scan is skipped. Pool capacity exhaustion only prevents rewrites that would need a new constant entry.
- Provides `fold_error!`, `fold_warn!`, `fold_info!`, `fold_debug!`, and `fold_trace!` macros through `oxide_log` targeting `oxide::kernel`.

## Key entry points and types

- `fold(f: &mut IRFunction) -> bool` (`src/lib.rs`): the single public pass entry point.
- `fold` runs `fold_function` on the function, recursively calls itself on each `nested` function in order, and returns whether any rewrite occurred in the function or its descendants. The boolean drives debug logging.
- `fold_function(f: &mut IRFunction) -> bool` (`src/propagate.rs`, internal): skips the function when `f.const_overflow` is true; otherwise scans instructions once, rewrites instructions in place, and reports whether any instruction changed.
- `fold_unary(op, constant)` (`src/fold_table.rs`, internal) computes unary folds for `VOID`, `NOT`, `TYPEOF`, `NEG`, `UNARY_PLUS`, and `BIT_NOT`.
- `fold_binary(op, left, right)` (`src/fold_table.rs`, internal) computes arithmetic folds for `ADD`, `SUB`, `MUL`, `DIV`, `MOD`, and `EXP`.
- `fold_c_group(op, left, right)` (`src/fold_table.rs`, internal) computes bitwise, shift, relational, equality, and strict-equality folds.
- `short_circuit(op, left)` (`src/fold_table.rs`, internal) chooses the surviving operand for `AND`, `OR`, and `NULLISH`.
- Coercion and domain helpers in `src/fold_table.rs`: `is_truthy`, `is_nullish`, `const_to_jsvalue`, `const_to_number`, `is_numeric`, `is_bigint`, and `is_foldable_c_operand`.
- Pool insertion (`src/propagate.rs`, internal): `const_eq` compares constants, and `intern` finds or appends a pool entry and returns its `u16` index when available.
- Consumed types: `IRFunction`, `Inst`, and `Operand` from `oxide_ir`; `OpCode` and `Constant` from `oxide_bytecode`; `JsValue` from `oxide_types`; `encode_key` from `oxide_types::string_forge`; coercion functions from `oxide_runtime_api`; logging through `oxide_log`.
- `num-bigint` supplies `BigInt` values for truthiness, negation, complement, and addition checks.

## Internal data flow

1. `fold(f)` calls `fold_function(f)`.
2. It then iterates `f.nested` in order and recursively calls `fold` on each child, combining changed flags with logical OR.
3. A child is folded even when the parent's `const_overflow` is set, because the skip check lives in `fold_function`.
4. `fold_function` returns `false` immediately when `f.const_overflow` is true.
5. Otherwise it builds a `label_targets` bitmap over `f.insts.len()` by marking every valid instruction index referenced from `f.label_pos`.
6. The known-constant table is a `Vec<Option<Constant>>` whose length is one plus the maximum register index observed through `def_reg` and `use_regs` across all instructions of the function.
7. For each instruction index in order, the scan first clears the entire known table (`known.fill(None)`) when that index is marked as a label target.
8. It then handles pure propagation sources. `LOAD_CONST` records the pool constant indexed by `inst.a` at `inst.rd`; `MOV` copies the known value of register `inst.a` to `inst.rd`. Non-register or missing inputs clear that destination entry, and both opcodes continue without folding.
9. For other instructions, the scan tries A-group folding first. `VOID` folds to `Undefined`; unary `NOT`, `TYPEOF`, `NEG`, `UNARY_PLUS`, and `BIT_NOT` require `inst.a` to be a register with a known constant.
10. Next it tries arithmetic `ADD`, `SUB`, `MUL`, `DIV`, `MOD`, and `EXP`, which require both operands to be known registers.
11. C-group bitwise, shift, and comparison opcodes also require two known registers before calling `fold_c_group`.
12. When a fold yields a value, `intern` either reuses an existing pool index or appends a new constant. On success the instruction is replaced at the same vector index with `Inst::load_const(inst.rd, idx)`, the destination's known entry becomes the folded value, and `changed` is set.
13. If insertion fails because the pool is full and the value is not already present, the instruction is untouched and its destination knowledge is cleared.
14. When A/C folding yields nothing, the scan tries B-group short-circuit selection for `AND`, `OR`, and `NULLISH` when the left operand is a known register.
15. `short_circuit` chooses either the left or right operand; the instruction is replaced at the same index with `Inst::inst_mov(inst.rd, selected_operand)`, and the destination's known entry is refreshed from the selected register when it is a register. Otherwise any prior knowledge for the destination register is cleared.
16. The scan finishes and returns `changed`. It has not changed the vector length, any label target index, or any other `IRFunction` field; downstream DCE removes instructions that lose consumers.

## Contracts and invariants

- **Forward-only propagation.** Knowledge flows only from earlier instructions in instruction-index order. There is no CFG traversal or path sensitivity.
- **Merge-point clearing.** Every label target clears all known values, including branch targets that are loop headers or otherwise reachable, so stale knowledge across a merge point cannot cause folding. Instructions after a label can regain knowledge from new `LOAD_CONST` or `MOV` definitions on that path.
- **In-place rewrite without deletion.** `fold` never removes or inserts instructions and never edits `label_pos`; a rewrite only replaces the `Inst` value at its existing index with a `LOAD_CONST` or `MOV` constructor.
- **Preserved structure.** Rewrites preserve instruction indices and jump structure, leaving instruction deletion and index compaction to DCE and CFG construction to downstream passes. Replacement constructors produce `ext`-free instructions.
- **Constant-pool reuse and capacity.** Each function has its own `constants: Vec<Constant>`. `intern` linearly scans existing entries with `const_eq`, returns the existing index on a match, and otherwise appends a clone with index `len - 1` only while `constants.len() < u16::MAX` (65,535).
- **Pool-full behavior.** At capacity `intern` returns `None`; the fold pass neither grows beyond `u16::MAX` entries nor sets `const_overflow`. Existing pool entries can still be reused and folded when the pool is full, and B-group rewrites to `MOV` remain enabled because they add no constants.
- **Constant equality.** `const_eq` compares `Constant::Number` values by `to_bits()`, distinguishing `-0.0` from `+0.0` and matching only identical NaN bit patterns. Other variants use derived `PartialEq`, so `Int`, `Boolean`, `BigInt`, `Null`, and `Undefined` compare by value, and `Constant::String` compares by encoded string contents.
- **String-key representation.** `Constant::String` holds the pool-key form produced by `oxide_types::string_forge::encode_key`.
- **TYPEOF string keys.** `fold_unary` for `TYPEOF` maps constant kinds to type text (`number`, `bigint`, `boolean`, `object`, `string`, `undefined`), collects its UTF-16 units, and stores `Constant::String(encode_key(&units))`.
- **String participation.** Truthiness for string constants checks whether the stored encoded key is empty. String constants are otherwise not converted to `JsValue` by `const_to_jsvalue`; they are excluded from binary arithmetic and from the C-group operand domain, so string relational, equality, and arithmetic operations remain runtime instructions.
- **Unary operand guards.** Unary `NOT` and `TYPEOF` fold across all constant variants. `NEG` folds BigInt by negation and numeric constants to `Number`, leaving other variants unchanged. `UNARY_PLUS` folds only `Int`/`Number` to `Number`; BigInt and non-numeric operands stay as runtime instructions so type errors remain observable. `BIT_NOT` preserves BigInt and folds `Int`/`Number` through `to_int32`, leaving other variants unchanged.
- **Binary arithmetic guards.** `fold_binary` requires both operands to be numeric (`Int`, `Number`, or `BigInt`) and rejects mixed BigInt/non-BigInt operands.
- **ADD folding.** `ADD` folds BigInt plus BigInt to `BigInt`; `Int` plus `Int` uses checked i32 addition and promotes overflow to `Number`; other numeric additions use actual `f64` addition and produce `Number`, without an identity shortcut, so `-0.0 + 0.0` folds to `+0.0`.
- **Other arithmetic guards.** For `SUB`, `MUL`, `DIV`, `MOD`, and `EXP`, BigInt operands are not folded; division or modulo by numeric zero is not folded, and `EXP` with a negative exponent is not folded. The remaining results are `Number` values computed with `f64` arithmetic.
- **C-group domain guard.** `fold_c_group` accepts only `Int`, `Number`, `Boolean`, and `Null` operands; `BigInt`, `String`, and `Undefined` are not folded.
- **C-group results.** Bitwise `BIT_AND`, `BIT_OR`, and `BIT_XOR` produce `Int`; `SHL`/`SHR` use `ToInt32` left operands and shift counts masked with `0x1F` and produce `Int`; `USHR` keeps `Int` when the result is at most `i32::MAX` and promotes to `Number` otherwise. Relational and equality comparisons produce `Boolean` using the shared coercion functions, with operator-specific operand swapping or result negation.
- **Truthiness and nullishness.** `is_truthy` handles `BigInt` as non-zero and `String` as non-empty, and uses `to_boolean` for the remaining constant variants. `is_nullish` is true only for `Null` and `Undefined`. These drive `NOT` folding and B-group `AND`/`OR`/`NULLISH` selection, where the selected operand may be any type because short-circuit results preserve the original operand value.
- **Determinism.** The pass is a deterministic linear scan with deterministic pool lookup by linear position; the suite checks that repeated folds of the same input produce identical instruction and constant vectors.

## Module relationships

- `oxide_fold` is called by `oxide_compiler::Compiler::compile_ir` as the constant-folding stage between emission and optional DCE, liveness, precise DCE, register allocation, and lowering.
- [generated/deps.md](./generated/deps.md) lists `oxide_compiler` as its only normal reverse dependency.
- It depends directly on `oxide_ir` for IR types and `oxide_bytecode` for opcodes and constants.
- It has no normal dependency on `oxide_emit`, `oxide_cfg`, `oxide_liveness`, `oxide_dce`, `oxide_regalloc`, `oxide_compiler`, or `oxide_vm`.
- It consumes `oxide_runtime_api::coercion` and `oxide_types::value::JsValue` so folded values share runtime operator semantics, and `oxide_types::string_forge::encode_key` so folded `TYPEOF` strings use the constant-pool key encoding shared with emit and the VM.
- Downstream `oxide_dce` operates on the rewritten instruction stream to remove dead `LOAD_CONST` and `MOV` results.
- `oxide_cfg` and `oxide_liveness` analyze the same instruction positions because `fold` preserves stream length and labels.
- `oxide_ir::lower::lower_owned` later encodes the final constants and instructions into `CompiledModule`.
- See [overview.md](./overview.md) for pipeline order and [GLOSSARY.md](../GLOSSARY.md) for constant folding, IR, constant pool, CFG, and DCE definitions.

## Change points and verification

- Adding or changing a fold rule requires updating the dispatch in `src/propagate.rs`, the corresponding rule and guards in `src/fold_table.rs`, and tests in `tests/fold_tests.rs`.
- Reuse the shared coercion helpers rather than duplicating runtime conversion logic.
- Changing constant-pool encoding or equality requires reviewing `const_eq` and `intern` together with `oxide_bytecode::module::Constant`, emit key generation, and VM constant loading. Keep `Number` bit comparison and string key encoding aligned with the other compile layers.
- Changing label or merge behavior must preserve the invariant that no instruction is deleted and `label_pos` is not remapped here. Tests `merge_point_clears_known` and `merge_point_does_not_block_same_path` pin the current merge-point clearing behavior.
- Verify the crate with `cargo nextest run -p oxide_fold`. All tests live in `tests/fold_tests.rs`; there are no inline `#[test]` functions in `src/`.
- Verified propagation and unary tests include `propagation_through_mov`, `propagation_chain`, `unknown_operand_not_folded`, `fold_not`, `fold_void`, `fold_typeof`, `fold_unary_plus`, and `fold_bit_not`.
- Verified arithmetic tests include `fold_add_int_int`, `fold_add_int_overflow_promotes`, `fold_sub_mul_div_mod`, `fold_div_by_zero_not_folded`, `fold_exp_negative_not_folded`, `fold_exp_positive`, `fold_add_bigint`, and `fold_add_bigint_mixed_not_folded`.
- Verified short-circuit, merge, and negative-zero tests include `fold_and_truthy_selects_right`, `fold_and_falsy_selects_left`, `fold_or_falsy_selects_right`, `fold_nullish_nullish_selects_right`, `fold_nullish_non_nullish_selects_left`, `merge_point_clears_known`, `merge_point_does_not_block_same_path`, `negative_zero_add_yields_positive_zero`, and `negative_zero_neg_yields_positive_zero`.
- Verified C-group and pool tests include `fold_bit_and_or_xor`, `fold_shifts`, `fold_comparisons`, `c_group_bigint_operand_not_folded`, `c_group_string_operand_not_folded`, `c_group_undefined_operand_not_folded`, `pool_full_disables_a_and_c_groups`, `const_overflow_skips_pass`, `fold_is_deterministic`, and `c_group_fold_is_deterministic`.
- Downstream pipeline verification includes `cargo nextest run -p oxide_compiler`, `cargo nextest run -p oxide_dce`, and `cargo nextest run -p oxide_liveness`.

## Known gaps

- In `fold_c_group`, relational comparisons map `relational_compare`'s `None` result to `false` with `unwrap_or(false)` before applying the `LTE`/`GTE` negation. An unordered comparison such as a `NaN` operand therefore folds to `true` for `LTE`/`GTE` while `LT`/`GT` fold to `false`; the test suite exercises a `NaN` comparison only for `LT`.
- Folding intentionally leaves several constant operations at runtime: string and BigInt value conversions except where listed, BigInt arithmetic beyond `ADD`, mixed BigInt arithmetic, division or modulo by zero, negative exponents, and C-group comparisons involving `BigInt`, `String`, or `Undefined`.
- For a hand-built malformed B-group instruction whose selected short-circuit operand is not a register, the rewrite still produces `MOV` but does not clear or update `known[rd]` because the refresh is guarded on a register source; well-formed emitter IR supplies registers and avoids this stale-knowledge path.
- The known table spans the maximum register index seen in `def_reg` and `use_regs`; instructions with malformed register-slot contents outside that contract are not separately diagnosed.
