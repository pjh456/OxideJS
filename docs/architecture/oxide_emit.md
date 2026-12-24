# oxide_emit — AST-to-IR emission for scripts and ES modules

`crates/oxide_emit` (layer 4; normal deps: `oxide_bytecode`, `oxide_ir`, `oxide_log`, `oxide_parser`, `oxide_runtime_api`, `oxide_types`)

## Responsibilities and boundaries

`oxide_emit` is the middle compiler stage: it lowers a parsed `oxide_parser::Program` into
an `oxide_ir::IRFunction`. The resulting function contains instructions, constants, label
positions, parameter layout, builtin register slots, upvalues, cells, metadata, and nested
function IR.

- Compiles scripts, direct or indirect eval scripts, REPL-persistent scripts, and ES
  modules to `Result<IRFunction, String>`. Module compilation loads, parses, and links
  dependencies recursively.
- Resolves scopes, hoisting, declarations, closures, class elements, and module linking.
  Optimization, CFG construction, liveness, register allocation, and lowering belong to
  downstream crates.
- Issues virtual registers that can exceed the VM's 253 ordinary slots; `oxide_regalloc`
  compresses them later. Immediate literal folding is local; general folding belongs to
  `oxide_fold::fold`.
- Delegates dependency lookup and loading to `ModuleSourceLoader` and canonicalizes the
  entry module path for module identity and cycle checks.
- Organizes code generation by concern: `program.rs`, `module.rs`, `emit.rs`,
  `compile_ctx.rs`, `symbol_table.rs`, `function_body.rs`, `capture/`, `prepass/`, `stmt/`,
  `expr/`, `class/`, `shared/`, `errors.rs`, and `emit_log.rs`.
- Does not execute JavaScript, produce bytecode, cache modules, or repair malformed ASTs.
  Unsupported forms return `Err(String)` from their dispatch points.

## Key entry points and types

- `Emitter` (`src/emit.rs`): emission facade with builder options `source_encoded`,
  `eval_with_chain_len`, `eval_chain_inner`, and `eval_super_derived`.
  `Emitter::emit_program(&Program, repl_persist, is_eval_script, has_env)` (`src/program.rs`)
  is the script and eval entry point: `repl_persist` makes top-level lexical bindings
  global-object properties, `is_eval_script` selects eval semantics, and `has_env` supplies
  a caller lexical environment for direct eval.
- `Emitter::emit_program_module(&Program, module_path, loader)` (`src/module.rs`) is the
  strict module entry point: it canonicalizes `module_path`, compiles the entry body,
  recursively loads dependencies, and links imports and exports.
- `ModuleSourceLoader`, `ResolvedModule { source, path, kind }`, and
  `ModuleKind { Js, Json, Text, Bytes }` (`src/module.rs`) form the dependency seam.
- `CompileCtx` (`src/compile_ctx.rs`) owns per-function instructions, constants, registers,
  labels, scope and with state, nested IR, captures, completion frames, module link state,
  and mode flags. Its `assemble_ir` method produces every `IRFunction`.
- `SymbolTable`, `ScopeKind { FunctionScope, BlockScope }`, and `Binding`
  (`src/symbol_table.rs`): lexical scope stack and binding metadata (register, initialized
  state, constness, lexical and predeclared flags, cell index, non-writability). `ScopeCtx`
  adds builtin, private-name, and private-brand metadata.
- `FunctionBodyContext`, `ParamSpec`, `FunctionFlags`, and `ClassElementHooks`
  (`src/function_body.rs`) feed `compile_function_body`; `LabelScope` is public in
  `src/emit_ctx.rs`. `EVAL_ENV_PARAM_NAME` (`@@eval_env`) and
  `EVAL_WITH_CHAIN_PARAM_NAME` (`@@eval_with_chain`) in `src/lib.rs` name the hidden
  direct-eval parameters.

## Internal data flow

1. **Script setup and prologue.** `emit_program` creates a `CompileCtx`, marks the global
   scope, records REPL and eval flags, reads strictness, and sets `source_encoded`,
   `global_lexical_root`, and derived-constructor context. Direct eval scans for the
   `EVAL_DIRECT_MARKER` label, declares synthetic environment parameters, and emits the
   environment prologue before user code.
2. **Declarations and guards.** `collect_fn_scope_names` drives guard emission: sloppy eval
   rejects non-writable global builtin names and emits `CHECK_VAR_LEX_COLLISION` or
   `CHECK_VAR_LEX_COLLISION_ENV` in sorted order; non-eval scripts run
   `emit_gdi_func_decl_checks`. Prepasses predeclare functions, vars, lexical bindings, and
   sloppy block functions; builtin references register in fixed slots. The global prologue
   emits define-if-absent properties for top-level vars and leaked block functions. Hoisted
   functions emit first, then directives and statements track the completion value, ending
   with `HALT`.
3. **Prepass and capture model.** `prepass/builtin_scan.rs` pre-registers referenced
   builtin globals excluding lexically declared names; `prepass/declare.rs` reserves
   declaration slots. `capture/upvalues.rs` computes a name-sorted captured-binding map and
   sorted upvalue vector; `capture/eval_prescan.rs` collects names visible at direct eval
   sites. `merge_injected_capture_names` merges and renumbers deterministically, and
   `assemble_ir` fills each upvalue's `enclosing_reg`.
4. **Statement and expression dispatch.** `emit_statement` (`src/stmt/mod.rs`) dispatches to
   basic, block, control, iteration, switch, with, exception, declaration, and module-export
   emitters, returning an optional completion-value register. `emit_expression`
   (`src/expr/mod.rs`) dispatches to literal, operator, member/chain, object/array,
   assignment, template, function/class, call, identifier, `this`, `yield`, `await`,
   parenthesized, meta-property, and sequence emitters. `errors.rs` builds runtime throw
   sequences and TDZ/const-write guards.
5. **Function bodies and classes.** `compile_function_body` computes `function_length` and
   `has_simple_params`, compiles parameter defaults and TDZ guards, conditionally creates
   `arguments`, instantiates bindings, emits `using` dispose marks, compiles the body, and
   appends the implicit `RETURN` before `assemble_ir`. Arrows and ordinary functions share
   this core; classes pass `ClassElementHooks` for extra bindings, captures, and fields.
6. **Direct eval channel.** In `expr/call.rs`, bare unshadowed `eval` resolves to
   `CALL_NATIVE` with three hidden registers: caller environment object, packed with-chain
   array, and marker register. Writeback reads changed properties into caller registers,
   cells, or upvalues and guards TDZ sentinels. Sloppy declarations target an overlay pushed
   as the caller variable environment; nested direct eval inherits that environment object.
7. **Module linking.** `emit_program_module` creates a strict, non-global context and emits
   the namespace via `__moduleObject`. Imports and re-exports are recorded with phase
   (`eager`, `defer`), attributes, and source order. Dependencies compile recursively into
   `ctx.nested` unless self or an ancestor defer back-edge uses a sentinel; eager cycles
   error and `ModuleKind::Bytes` is rejected. Data modules compile to `__moduleData`. Phase
   two follows statement order: defer statements hoist transitive top-level-await
   dependencies, eager statements evaluate through `__moduleEval`, and async dependencies
   aggregate through `__moduleWaitAll`.
8. **IR assembly.** `assemble_ir` moves instructions, label positions, constants, builtin
   slots, upvalue captures, and nested IR into `IRFunction`. It computes `cells_needed` and
   `cell_names`, sets `n_registers = max_regs`, carries strict/generator/async/class/top-level
   flags and `const_overflow`, and clears transient compilation state.

## Contracts and invariants

- **Deterministic output.** Captured names, upvalue names, module export names, and sorted
  guard sets drive emission in stable order; repeated compilation of the same source must
  produce identical IR and lowered bytecode.
- **Constant pool.** `CompileCtx::add_constant` deduplicates keyed constants by value
  (`Number` by bits, plus `Int`, `BigInt`, `String`, `Boolean`, `Null`, `Undefined`). At the
  16-bit index limit it sets `const_overflow` and returns `u16::MAX`; lowering rejects the
  overflow.
- **Cell encoding.** Captured bindings receive sorted cell indices. `MAKE_CELL` carries the
  cell index in the low byte; `0x0100` marks an uninitialized TDZ cell. Closures and eval
  writeback preserve cell identity so TDZ and shared mutation stay coherent; `cell_names`
  supplies runtime error names.
- **Global declaration invariants.** The global prologue uses define-if-absent writes so
  existing properties keep their values. `BUILTIN_GLOBALS` and
  `NON_WRITABLE_GLOBAL_BUILTINS` (`undefined`, `NaN`, `Infinity`) are the shared name sets.
- **TDZ, const, and dispose guards.** Uninitialized bindings emit runtime `ReferenceError`
  throws at static read/write points; captured bindings defer TDZ to runtime cell checks.
  Const or strict non-writable assignments emit a `TypeError` throw. Each `DISPOSE_MARK` has
  a matching `DISPOSE_POP`, and `assemble_ir` debug-asserts that `dispose_depth` reaches
  zero. `RETURN`, `BREAK`, and `CONTINUE` encode escape and dispose counts in extension
  words; completion frames preserve `Value`, `Undefined`, or `Empty`.
- **Eval environment contract.** Direct eval materializes caller bindings into a hidden
  environment object and restores changes by writeback, skipping TDZ-sentinel cells and
  upvalues. Sloppy declarations survive through an overlay object; chain-inner evaluation
  preserves lexical lookup order.
- **Module invariants.** Top-level module code is strict and non-global. Eager cycles error;
  self-import and ancestor defer back-edges use alias or sentinel forms. Defer-only
  dependencies are not evaluated at prelude time, while mixed dependencies evaluate at
  their eager statement position. Live export machinery activates only for reassignable
  exports or self namespace imports. Top-level execution returns `undefined`; dependency
  module functions return their namespace object.
- **Failure boundary.** Unsupported syntax and invalid module states return `Err(String)`;
  debug assertions guard internal scope, label, and dispose-depth invariants.

## Module relationships

- [generated/deps.md](./generated/deps.md) places `oxide_emit` at layer 4 with normal
  dependencies on `oxide_parser`, `oxide_ir`, `oxide_bytecode`, `oxide_log`, `oxide_types`,
  and `oxide_runtime_api`. Its normal dependents are `oxide_compiler`, `oxide_engine`, and
  `oxide_test262`; `oxide_engine` implements `ModuleSourceLoader` with `FileModuleLoader`.
- `oxide_ir::lower` consumes emitted `IRFunction` values; `oxide_ir` never depends on
  `oxide_emit`. `oxide_cfg`, `oxide_dce`, and `oxide_liveness` use `oxide_emit` only as a
  dev-dependency. See [overview.md](./overview.md) for pipeline placement and
  [GLOSSARY.md](../GLOSSARY.md) for terminology.

## Change points and verification

- Run `cargo nextest run -p oxide_emit` for all crate tests.
- Integration suites are `tests/emit_ir_tests.rs`, `tests/module_link_tests.rs`, and
  `tests/fold_tests.rs`; verified tests include `emission_order_stable_across_compiles`,
  `gdi_prologue_covers_var_not_lexical`, `closure_captures_cell_and_upvalue`,
  `import_binding_prelude`, `circular_import_compile_error`,
  `defer_only_dep_not_evaluated`, and `fold_hit_matrix`.
- Adding a statement or expression node requires updating dispatch and the owning domain
  module with focused IR assertions; unsupported fallback arms return `Err`.
- Changing scope, captures, eval-prescan, writeback, or synthetic names affects cell
  numbering, upvalues, TDZ guards, and module linking; verify deterministic compilation.
- Changing hidden eval keys, module native names, opcodes, `ModuleSourceLoader`, or
  `ResolvedModule` requires matching VM, bytecode, host loader, and module-linking tests.

## Known gaps

- Verified `Err` paths reject rest parameters with destructuring, class accessor properties,
  `ModuleKind::Bytes`, circular eager imports, `import.meta`, TS non-null chains, and
  compound destructuring assignment.
- Import bindings read in nested closures remain link-time snapshots, and star re-export
  forwarding or re-export chains remain snapshot-based in the emitter.
