# oxide_ir — IR representation, register contract, and bytecode lowering

`crates/oxide_ir` (layer 1; internal normal dependencies: `oxide_bytecode`, `oxide_log`). See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities and boundaries

- Defines the single-function IR (`IRFunction`) that sits between the AST and bytecode. The structure groups code, constant data, parameter bindings, built-in bindings, closure captures, function metadata, and nested functions.
- Defines `Inst`, the typed IR instruction with opcode, three operand slots, and extension words, plus `Operand` and `LabelId` so register indices are never bare integers in IR.
- Provides instruction constructors that centralize extension-word counts and encodings across inline-cache, call, spread, accessor, private-member, template, generator, and jump instruction families.
- Provides the shared register contract on `Inst`: `def_reg`, `use_regs`, `is_pure`, `clobbers`, and `call_arg_window_base` in `src/contract.rs`. CFG consumers, DCE, liveness, and register allocation use this contract as the single source of instruction register semantics.
- Provides lowering from `IRFunction` to `CompiledModule` in `src/lower.rs`, including label-offset resolution and recursive lowering of nested functions into `sub_modules`.
- Exports the `ir_error!`, `ir_warn!`, `ir_info!`, `ir_debug!`, and `ir_trace!` macros, routed through `oxide_log` to the `oxide::kernel` target.
- Does not parse source or build IR from an AST; those belong to `oxide_parser` and `oxide_emit`.
- Does not run CFG construction, liveness, DCE, or register allocation, and does not own their analysis views.
- Does not assign flattened submodule ids or set the ES-module flag. `lower_owned` writes `flat_id: 0` and `is_es_module: false`; downstream flattening and module compilation own those values.
- Does not execute bytecode or validate arbitrary instruction streams beyond the checks in lowering.

## Key entry points and types

- `IRFunction` (`src/lib.rs`) is constructed empty by `IRFunction::new()` or `Default::default()`.
- `IRFunction` code domain: `insts: Vec<Inst>`, `label_pos: Vec<Option<usize>>`, and `label_count: u32`.
- `IRFunction` data, binding, and built-in domains: `constants: Vec<Constant>`, `param_layout: ParamLayout`, and `builtin_reg_map: Vec<(String, u32)>`.
- `IRFunction` closure domain: `upvalue_captures: Vec<UpvalueCapture>`, `cells_needed: u8`, and `cell_names: Vec<String>` indexing own-cell binding names.
- `IRFunction` function-kind metadata: `is_arrow`, `is_class_constructor`, `is_derived_constructor`, `needs_home_object`, `is_generator`, `is_async`, and `is_strict`.
- `IRFunction` callable metadata: `n_registers`, `captured_this_const_idx`, `function_name`, `function_name_reg`, `function_length`, and `has_simple_params`.
- `IRFunction` compilation flags: `is_top_level` marks top-level script functions whose `STORE_VAR` writes remain observable, and `const_overflow` records that emission overflowed the constant pool.
- `IRFunction` nested domain: `nested: Vec<IRFunction>` holds child functions recursively.
- `ParamLayout` (`src/lib.rs`): `base` and `count` describe a contiguous parameter register segment starting at `base`; it is the call-contract layout consumed by register allocation.
- `Operand` (`src/operand.rs`): `Reg(u32)`, `Const(u16)`, `Label(u32)`, `Imm(u16)`, `This`, `NewTarget`, and `None`. `LabelId` is a `u32` alias whose value indexes `label_pos`.
- `Inst` (`src/inst.rs`): `op: OpCode`, `rd`, `a`, `b: Operand`, and `ext: SmallVec<[u32; 4]>`. `Inst::new` builds an instruction with empty extension words.
- Inline-cache and call constructors: `ic_get`, `ic_set`, `member_inc`, `member_dec` reserve `IC_EXT_WORDS` zero extension words; `call`, `call_native`, `new_expression`, and `super_call` store `nargs`; spread variants encode static and spread argument words with source markers.
- Property, accessor, global, and object constructors cover accessor definitions with optional attributes or dynamic keys, global property and lexical-store forms, `rest_object`, `spread_object`, `new_object`, and `set_prop_batch`.
- String and register-allocation constructors include `concat_n`, `template_str`, `get_template_object`, `inst_mov`, `inst_spill`, and `inst_unspill`.
- Simple load and closure constructors include `load_const`, `create_closure`, `create_arguments`, and `create_rest_array`; generator and async constructors include `yield_value`, `yield_star`, `suspend_body`, and `await_expr`.
- Jump and exception constructors include `jmp`, `brk`, `cont`, `ret`, `jmp_if_false`, `jmp_if_true`, `jmp_if_nullish`, `try_begin`, `try_finally_begin`, and `try_finally_enter`.
- Contract methods (`src/contract.rs`): `Inst::def_reg() -> Option<u32>`, `Inst::use_regs() -> SmallVec<[u32; 4]>`, and `Inst::is_pure(&IRFunction) -> bool`.
- Clobber and window helpers (`src/contract.rs`): `Inst::clobbers(arg_window_base: u32) -> SmallVec<[u32; 8]>` and `call_arg_window_base(&IRFunction) -> u32`.
- Lowering entry points (`src/lower.rs`): `lower_owned(IRFunction) -> Result<CompiledModule, String>` consumes the function, while `lower(&IRFunction) -> Result<CompiledModule, String>` clones and delegates to `lower_owned`.

## Internal data flow

1. `oxide_emit` constructs an `IRFunction`: instructions are created through `Inst::new` or the constructor families.
2. Emit records label targets in `label_pos`, adds constants to `constants`, fills `param_layout` and `builtin_reg_map`, records closure captures, sets metadata flags, and appends child functions to `nested`.
3. Analysis passes read `IRFunction` without embedding analysis state in it: `oxide_cfg` stores basic blocks as instruction index ranges, `oxide_liveness` derives live sets, and `oxide_regalloc` rewrites virtual registers to physical registers before lowering.
4. `oxide_fold` rewrites instructions in place and may append constants to the constant pool; it leaves instruction count, instruction positions, and `label_pos` unchanged.
5. `lower_owned` first checks constant-pool validity: it rejects `const_overflow == true` or more than `u16::MAX` constants with `RangeError: too many constants`.
6. Next it scans `rd`, `a`, and `b` of every instruction for explicit `Operand::Reg` values above 253 and rejects them with the too-many-registers error.
7. It then checks `n_registers <= 254`, rejecting larger counts with the same too-many-registers error to prevent silent truncation to the `u8` field of `CompiledModule`.
8. For each instruction, lowering records its starting `Instr` index in `inst_to_instr` and either encodes the instruction and appends its extension words or, for jump-family opcodes, records `(start_index, label)` and emits a zero placeholder offset in the `b` slot while appending extension words.
9. For non-jump instructions, lowering writes `rd` and encodes the `a`/`b` pair: `Const` and `Imm` in the `a` slot split into low and high bytes, while values in other slots use the low byte.
10. Jump offsets are backpatched after encoding: the target instruction index comes from `label_pos[label]`, the offset is `target_instr - instr_idx` measured in `Instr` words including extension words, and the result must fit in `i16`.
11. Missing label entries, target indices past the instruction list, non-label jump operands, and out-of-range offsets return `Err`.
12. Each child in `nested` is recursively lowered with `lower_owned` and wrapped in `Arc<CompiledModule>` in the parent's `sub_modules`.
13. The returned module receives `Arc<[Instr]>` bytecode, the constant pool, register-window fields (`n_registers`, `n_args`, `param_base`), built-in bindings, captures, function flags and names, cell metadata, and fixed `flat_id: 0`, `is_es_module: false`.
14. Downstream `oxide_compiler::flatten::flatten_submodules` assigns `flat_id` values and rewrites `CREATE_CLOSURE` operands; the VM consumes the resulting `CompiledModule` tree, not `IRFunction`.
15. `lower` simply clones the whole `IRFunction` and passes ownership to `lower_owned`, so both entry points share one encoding path.

## Contracts and invariants

- **Register numbering.** Ordinary IR registers are virtual registers that register allocation converges to physical numbers at most 253. Slots 254 and 255 are reserved for `this` and `new.target`; IR represents them with `Operand::This` and `Operand::NewTarget`, never as raw `Operand::Reg(254)` or `Operand::Reg(255)`. Lowering maps `This` to 254 and `NewTarget` to 255, and rejects explicit `Reg` values above 253.
- **Register count.** `n_registers` is the count of available registers and must be at most 254; lowering rejects larger counts.
- **`None` maps to register 0.** In register slots, `Operand::None` resolves to register 0 in both `contract.rs` (`reg_of`) and lowering (`operand_to_u8`). `Const`, `Imm`, and `Label` are not registers and yield no register in `reg_of`.
- **Immediate splitting.** A `Const` or `Imm` in the `a` slot is split into low and high bytes during lowering; in `rd` or `b` slots it is written as its low byte. `This`/`NewTarget` and `None` encode directly to 254, 255, and 0.
- **Label layout.** A label id indexes `label_pos`; entries hold the target instruction index or `None`. Lowering resolves only labels referenced by jump instructions and errors if the entry is missing or points past the instruction list. Jump offsets are signed 16-bit instruction-word offsets and include extension words.
- **Extension words.** Instruction constructors own the extension-word layout. Inline-cache instructions start with `IC_EXT_WORDS` zero words for runtime slots.
- **Call and spread layouts.** Call-family instructions store `nargs` in the low bits of `ext[0]`, with the live call-window bound filled by register allocation. Spread calls store `nstatic | (nspread << 8)` followed by ordered argument words where spread-source registers carry the high-bit marker.
- **Other extension families.** Template strings, private operations, accessors, global lexical writes, object construction, and jump/escape instructions use their documented per-family layouts, including packed escape counts for `BREAK`, `CONTINUE`, and `RETURN`.
- **Instruction contract resolution.** `def_reg` reads the opcode's `OpSemantics::def` slot: direct slots resolve through the operand, `Reg0` yields register 0, and def specs such as ranges or spread lists yield none.
- **Use resolution.** `use_regs` walks `uses` in order: fixed slots, `Reg0`, contiguous `Range` registers sized by `ext[0]`, `SpreadArgs` register words, `TemplateExprs` marked expression words, non-zero `BrandReg`, and `ExtReg`.
- **Per-opcode register facts.** `CALL`/`CALL_NATIVE` implicitly define register 0; `GET_PROP` writes the `a` slot while `GET_PROP_DYNAMIC` writes the `b` slot; `IC_GET_PROP` both reads and defines its `a` slot; `HALT` implicitly uses register 0; `RETURN` with `None` maps to register 0.
- **Purity.** `is_pure(f)` is the static `OpSemantics::pure` flag except that `LOAD_VAR` with `a == Operand::This` in a function with `is_derived_constructor` is not pure, because reading `this` before `super()` can throw a `ReferenceError`.
- **Impure families.** `STORE_VAR` is always impure, as are calls, property writes, iterator operations, `SPILL`/`UNSPILL`, `CREATE_ARGUMENTS`, and control-flow or exception instructions. Purely computed operations are deletable only when their results are unused.
- **Native clobber contract.** `clobbers(arg_window_base)` applies only to `CALL_NATIVE`, `IC_GET_PROP`, `CALL_SPREAD`, `NEW_EXPRESSION_SPREAD`, and `SUPER_CALL_SPREAD`, reporting registers 0, 253, and 254 plus the window band `arg_window_base..=253` when the base is at most 253.
- **Call-window base.** `call_arg_window_base` computes `254 - max_nargs` from the low byte of `ext[0]` across call and spread call families, defaulting to 254 when there are no calls. Liveness does not treat clobbered registers as instruction kills; the interference graph and call-window encoding consume this contract.
- **Constant pool limits.** `lower_owned` rejects `const_overflow == true` or a constant pool longer than `u16::MAX` entries (65,535) with `RangeError: too many constants`. This check runs before register checks so pool overflow is reported first and dense register bitsets are not built for an already invalid function.
- **Lowering errors as contract keys.** Downstream code may match lowering error strings such as `RangeError: too many constants`, `RangeError: function body uses too many registers (max 253)`, `Label {n} not found in bytecode map`, and `RangeError: jump offset out of range`. Changing these strings requires updating consumers and tests together.
- **Ownership.** `lower_owned` moves `constants`, `builtin_reg_map`, metadata strings, captures, and cell names into the module and consumes nested functions; `lower` clones the whole `IRFunction` and then performs the same single encoding path.
- **Fixed output fields.** Lowering sets `flat_id` to 0 and `is_es_module` to false; flattening and module compilation update those fields afterward.

## Module relationships

- `oxide_ir` consumes `oxide_bytecode` for `OpCode`, `OpSemantics`, slot specifications, instruction encoders and decoders, `CompiledModule`, `Constant`, `UpvalueCapture`, inline-cache widths, and global lexical marker bits.
- It consumes `oxide_log` for its exported logging macros and `smallvec` for extension and register lists.
- [generated/deps.md](./generated/deps.md) records normal reverse dependencies on `oxide_ir` from `oxide_cfg`, `oxide_compiler`, `oxide_dce`, `oxide_emit`, `oxide_fold`, `oxide_liveness`, and `oxide_regalloc`.
- `oxide_ir` has no normal dependency on `oxide_emit` or `oxide_vm`.
- `oxide_emit` constructs IR values and calls instruction constructors; `oxide_fold` mutates IR instructions and constant pools.
- `oxide_cfg`, `oxide_liveness`, `oxide_dce`, and `oxide_regalloc` read IR and call the contract methods rather than reimplementing per-opcode register rules inside each pass.
- `oxide_compiler` sequences the passes and calls lowering; `oxide_vm` consumes the resulting `CompiledModule` and `oxide_bytecode` instruction encoding rather than `IRFunction` directly.
- The compilation pipeline is described in [overview.md](./overview.md); IR, virtual register, constant pool, and lowering terms are defined in [GLOSSARY.md](../GLOSSARY.md).

## Change points and verification

- Adding or modifying an opcode starts in `oxide_bytecode`'s single opcode table and requires updating the corresponding `Inst` constructor or slot usage here, the lowering encoding path when layout changes, and the contract expectations in `tests/contract_tests.rs` and `tests/inst_constructors_tests.rs`.
- Changing register semantics requires keeping `def_reg`, `use_regs`, `is_pure`, `clobbers`, `lower.rs` operand mapping, and VM dispatch behavior aligned.
- In particular, `None`-to-register-0 mapping and the concurrent `This`/`NewTarget` mapping to 254/255 must remain consistent across `contract.rs` and `lower.rs`.
- Changing instruction or extension-word layouts requires coordinating constructors, lowering, `oxide_bytecode` width helpers and disassembly, register-allocation rewrites, and VM handlers.
- Changing lowering checks or error strings requires updating downstream error consumers and tests. The check order is part of observable error priority.
- Verify the crate with `cargo nextest run -p oxide_ir`. Integration tests live in `tests/contract_tests.rs`, `tests/inst_constructors_tests.rs`, and `tests/lowering_tests.rs`; there are no inline `#[test]` functions in `src/`.
- Verified contract tests include `opcode_semantics_golden_table`, `load_var_this_derived_constructor_special_case`, `native_dispatch_clobbers_cover_reserved_and_window_band`, `call_arg_window_base_counts_range_and_spread_static_args`, and `none_slot_maps_to_reg0`.
- Verified lowering tests include `this_and_new_target_map_to_254_255`, `n_registers_overflow_errors`, `explicit_reg_254_errors`, `const_overflow_errors`, `const_overflow_flag_errors`, `missing_label_errors`, `jump_offset_overflow_errors`, `jump_offset_counts_ext_words_in_target`, and `nested_ir_functions_pack_into_sub_modules`.
- Downstream integration checks for IR consumers include `cargo nextest run -p oxide_compiler`, `cargo nextest run -p oxide_dce`, `cargo nextest run -p oxide_liveness`, and `cargo nextest run -p oxide_regalloc`.

## Known gaps

- `ParamLayout.base` and `ParamLayout.count` are `u32`, but lowering casts them directly to the `u8` fields `param_base` and `n_args` without explicit range checks; only explicit instruction registers and `n_registers` are bounds-checked.
- Lowering validates labels only when jump instructions reference them. Unreferenced `label_pos` entries, gaps in label ids, and `label_count` consistency are not validated by the lowering pass itself.
- The register contract is derived from opcode metadata and slot parsing without a separate verifier; malformed hand-built IR whose operand slots do not match the opcode family may encode without a structural error.
- Lowering does not check that `label_pos` entries are sorted or that label targets are terminated by a terminator opcode; these remain properties expected from emission and downstream analysis.
