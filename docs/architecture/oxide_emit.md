# oxide_emit — AST-to-IR emission for scripts and ES modules

`crates/oxide_emit` is layer 4. Normal deps: `oxide_bytecode`, `oxide_ir`, `oxide_log`,
`oxide_parser`, `oxide_runtime_api`, `oxide_types`.

## Responsibilities and boundaries

`oxide_emit` is the middle compiler stage.

It lowers a parsed `oxide_parser::Program` into an `oxide_ir::IRFunction`.

It holds instructions, constants, label positions, and parameter layout.

It holds builtin slots, upvalues, cells, metadata, and nested function IR.

- Compiles scripts, direct/indirect eval scripts, REPL scripts, and ES modules.
- Module compilation loads, parses, and links dependencies recursively.
- Resolves scopes, hoisting, declarations, closures, and class elements.
- Module linking is also resolved here.
- Optimization, CFG, liveness, regalloc, lowering belong downstream.
- Issues virtual registers beyond the VM's 253 ordinary slots; `oxide_regalloc`
  compresses them later.
- Immediate literal folding is local; general folding belongs to `oxide_fold::fold`.
- Delegates dependency lookup to `ModuleSourceLoader`; canonicalizes the entry path.
- Organizes code generation by concern: `program.rs`, `module.rs`, `emit.rs`,
  `compile_ctx.rs`, `symbol_table.rs`, `function_body.rs`, `capture/`, `prepass/`,
  `stmt/`, `expr/`, `class/`, `shared/`, `errors.rs`, `emit_log.rs`.
- Does not execute JavaScript, produce bytecode, cache modules, or repair ASTs.
- Unsupported forms return `Err(String)` from their dispatch points.

## Key entry points and types

- `Emitter` (`src/emit.rs`): emission facade with builder options `source_encoded`,
  `eval_with_chain_len`, `eval_chain_inner`, and `eval_super_derived`.
- `Emitter::emit_program` (`src/program.rs`) is the script and eval entry point.
- `repl_persist` makes top-level lexical bindings global-object properties.
- `is_eval_script` selects eval semantics; `has_env` supplies the caller environment.
- `Emitter::emit_program_module` is the strict module entry point.
- It canonicalizes `module_path`, compiles the entry body, loads deps, links exports.
- `ModuleSourceLoader`, `ResolvedModule`, and `ModuleKind` form the dependency seam.
- They live in `crates/oxide_emit/src/module.rs`.
- `CompileCtx` (`src/compile_ctx.rs`) owns instructions, constants, registers, labels.
- It owns scope/with state, nested IR, captures, completion frames, link state.
- It owns mode flags. `assemble_ir` produces every `IRFunction`.
- `SymbolTable`, `ScopeKind`, and `Binding` (`src/symbol_table.rs`) form the scope stack.
- Binding metadata: register, initialized state, constness.
- Also lexical flags, cell index, and non-writability.
- `ScopeCtx` adds builtin, private-name, and private-brand metadata.
- `FunctionBodyContext`, `ParamSpec`, `FunctionFlags`, and `ClassElementHooks` feed
  `compile_function_body` from `src/function_body.rs`.
- `LabelScope` is public in `src/emit_ctx.rs`.
- Hidden direct-eval parameters: `EVAL_ENV_PARAM_NAME` (`@@env`),
  `EVAL_WITH_CHAIN_PARAM_NAME` (`@@with_chain`).
- Auxiliary names: `EVAL_LEX_PARAM_NAME` (`@@lex`), `EVAL_NODEL_PARAM_NAME` (`@@nodel`),
  `EVAL_CONST_PARAM_NAME` (`@@const`), `EVAL_OVERLAY_PARAM_NAME` (`@@overlay`) in lib.rs.

## Internal data flow

1. **Script setup and prologue.**
   - `emit_program` creates a `CompileCtx`, marks the global scope, records REPL flags.
     It reads strictness, sets `source_encoded`, `global_lexical_root`, super ctx.
   - Direct eval scans for `EVAL_DIRECT_MARKER` and declares synthetic environment
     parameters. It emits the environment prologue before user code.
2. **Declarations and guards.** `collect_fn_scope_names` drives guard emission.
   - Sloppy eval rejects non-writable builtin names and emits collision checks.
   - It emits `CHECK_VAR_LEX_COLLISION` or `CHECK_VAR_LEX_COLLISION_ENV` in sorted order.
   - Non-eval scripts run `emit_gdi_func_decl_checks`.
   - Prepasses predeclare functions, vars, lexical bindings, block functions.
   - The global prologue emits define-if-absent properties for top-level vars
     and leaked block functions. Builtin references register in fixed slots.
   - Hoisted functions emit first. Directives track completion, ending with `HALT`.
3. **Prepass and capture model.**
   - `prepass/builtin_scan.rs` pre-registers builtin globals, excluding lexical names.
   - `prepass/declare.rs` reserves declaration slots.
   - `capture/upvalues.rs` computes the name-sorted captured-binding map and upvalues.
   - `capture/eval_prescan.rs` collects names visible at direct eval sites.
   - `merge_injected_capture_names` merges and renumbers deterministically.
   - `assemble_ir` fills each upvalue's `enclosing_reg`.
4. **Statement and expression dispatch.**
   - `emit_statement` (`src/stmt/mod.rs`) dispatches to basic, block, control, iteration,
     switch, with, exception, declaration, and module-export emitters.

     It returns an optional completion-value register.
   - `emit_expression` (`src/expr/mod.rs`) dispatches to literal, operator, member/chain,
     object/array, assignment, template, function/class, call, identifier,
   - Plus this, yield, await, parenthesized, meta-property, and sequence emitters.
   - `errors.rs` builds runtime throw sequences and TDZ/const-write guards.
5. **Function bodies and classes.**
   - `compile_function_body` computes `function_length` and `has_simple_params`.
   - It compiles parameter defaults and TDZ guards, conditionally creates `arguments`,
     instantiates bindings, emits `using` dispose marks, and compiles the body.
   - It appends the implicit `RETURN` before `assemble_ir`.
   - Arrows and ordinary functions share this core; classes pass `ClassElementHooks`.
6. **Direct eval channel.** Bare unshadowed `eval` resolves to `CALL_NATIVE`.
   - Three hidden registers: caller env object, packed with-chain array, and meta.
   - Marker is an undefined placeholder. The eval function takes three.
   - The eval frame has slots 1-7: env, chain, meta, lex, nodel, const, overlay.
   - The frame header unpacks meta[1..5] into the four auxiliary registers.
   - Writeback reads changed properties into caller registers, cells, or upvalues.
   - Writeback guards TDZ sentinels.
   - Sloppy declarations target an overlay carried in meta[4].
   - The overlay is pushed as the caller variable env; nested eval inherits.
7. **Module linking.** `emit_program_module` creates a strict, non-global context.
   - It emits the namespace via `__moduleObject`. Imports record phase and attributes.
   - Dependencies compile recursively into `ctx.nested` unless a self or ancestor
     defer back-edge uses a sentinel. Eager cycles error; `ModuleKind::Bytes` errors.
   - Data modules compile to `__moduleData`. Phase two follows statement order.
   - Defer statements hoist transitive top-level-await dependencies.
   - Eager statements use `__moduleEval`; async deps use `__moduleWaitAll`.
8. **IR assembly.**
   - `assemble_ir` moves instructions, label positions, constants, builtin slots,
     upvalue captures, and nested IR into `IRFunction`.
   - It computes `cells_needed` and `cell_names`, sets `n_registers = max_regs`.
   - It carries strict/generator/async/class/top-level flags and `const_overflow`.
   - It clears transient compilation state.

## Contracts and invariants

- **Deterministic output.** Compiling the same source twice gives identical IR.
- Captured, upvalue, export, and sorted guard names drive emission order.
- **Constant pool.** `CompileCtx::add_constant` deduplicates keyed constants by value.
- It covers Number (by bits), Int, BigInt, String, Boolean, Null, Undefined.
- At the 16-bit limit it sets `const_overflow`, returns `u16::MAX`; lowering rejects.
- **Cell encoding.** Captured bindings receive sorted cell indices.
- `MAKE_CELL` carries the cell index in the low byte; `0x0100` marks an uninitialized TDZ.
- Closures and eval writeback preserve cell identity for TDZ and mutation.
- `cell_names` supplies runtime error names.
- **Global declaration invariants.** The prologue uses define-if-absent writes.
- Existing properties keep their values.
- Shared name sets: `BUILTIN_GLOBALS`, `NON_WRITABLE_GLOBAL_BUILTINS` (undefined, NaN).
- **TDZ, const, and dispose guards.** Uninitialized bindings emit `ReferenceError`.
- Static read/write points raise them; captured bindings defer TDZ.
- Const or strict non-writable assignments emit a `TypeError` throw.
- Each `DISPOSE_MARK` has a `DISPOSE_POP`; `assemble_ir` asserts `dispose_depth` zero.
- `RETURN`, `BREAK`, `CONTINUE` encode escape/dispose counts; frames preserve states.
- **Eval environment contract.**
- Direct eval materializes caller bindings into a hidden environment object.
- Writeback restores changes and skips TDZ-sentinel cells and upvalues.
- Sloppy declarations survive via an overlay; chain-inner eval keeps order.
- **Module invariants.** Top-level module code is strict and non-global.
- Eager cycles error; self-import and defer back-edges use alias/sentinel forms.
- Defer-only deps are not evaluated at prelude; mixed ones at eager position.
- Live export machinery activates only for reassignable exports or self imports.
- Top-level execution returns `undefined`; dependency modules return the namespace.
- **Failure boundary.** Unsupported syntax and invalid module states return `Err`.
- Debug assertions guard internal scope, label, and dispose-depth invariants.

## Module relationships

- [generated/deps.md](./generated/deps.md) places `oxide_emit` at layer 4.
- Normal deps: `oxide_parser`, `oxide_ir`, `oxide_bytecode`, `oxide_log`, `oxide_types`,
  `oxide_runtime_api`.
- Normal dependents: `oxide_compiler`, `oxide_engine`, `oxide_test262`.
- `oxide_engine` implements `ModuleSourceLoader` with `FileModuleLoader`.
- `oxide_ir::lower` consumes `IRFunction` values; `oxide_ir` never depends on it.
- `oxide_cfg`, `oxide_dce`, `oxide_liveness` use `oxide_emit` as dev-dependency.
- See [overview.md](./overview.md) and [GLOSSARY.md](../GLOSSARY.md).

## Change points and verification

- Run `cargo nextest run -p oxide_emit` for all crate tests.
- Integration suites: `tests/emit_ir_tests.rs`, `tests/module_link_tests.rs`,
  `crates/oxide_emit/tests/fold_tests.rs`.
- Verified tests: `emission_order_stable_across_compiles`,
  `gdi_prologue_covers_var_not_lexical`, `closure_captures_cell_and_upvalue`.
- Also: `import_binding_prelude`, `circular_import_compile_error`,
  `defer_only_dep_not_evaluated`, `fold_hit_matrix`.
- Adding a node requires updating dispatch and adding focused IR assertions.
- Unsupported fallback arms return `Err`.
- Changing scope, captures, eval-prescan, writeback, or synthetic names affects
  numbering, upvalues, TDZ guards, and module linking.
- Verify deterministic compilation after such changes.
- Changing hidden eval keys, module native names, opcodes, `ModuleSourceLoader`,
  `ResolvedModule` requires VM, bytecode, host loader, module-linking tests.

## Known gaps

- Verified `Err` paths reject rest parameters with destructuring, class accessors,
  `ModuleKind::Bytes`, circular eager imports, `import.meta`, TS non-null chains.
- Import bindings in nested closures and star re-export chains remain snapshots.