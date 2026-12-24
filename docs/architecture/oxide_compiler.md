# oxide_compiler — AST-to-bytecode compilation pipeline, cache keys, submodule flattening, and default compiler service

`crates/oxide_compiler` (layer 5; normal dependencies: `oxide_bytecode`, `oxide_cfg`, `oxide_dce`, `oxide_emit`, `oxide_fold`, `oxide_ir`, `oxide_liveness`, `oxide_log`, `oxide_parser`, `oxide_regalloc`, `oxide_runtime_api`; dev-dependency: `oxide_code_cache`). See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities and boundaries

- Provides `Compiler`, the workspace compilation entry for scripts and ES modules, lowering a parsed `Program` through emission, optimization, bytecode lowering, and submodule flattening into a `CompiledModule`.
- Owns the fixed ordering and gating of the optional IR passes: constant folding, conservative DCE, liveness, precise DCE, register allocation, and call-window encoding.
- Computes the production compilation cache key `compiled_module_cache_key` from source text and provides AST structural hashes `structural_hash` and `compiled_module_hash` for structural equality checks and tests.
- Implements `flatten_submodules`, the final pass that assigns global preorder `flat_id` values across the nested module tree and rewrites `CREATE_CLOSURE` operands.
- Provides `DefaultCompilerService`, a stateless implementation of `oxide_runtime_api::CompilerService` for dynamic script, eval-script, and module compilation.
- Does not parse source in the `Compiler` entry itself; callers supply a parsed `Program` or use `DefaultCompilerService`, `oxide_engine`, or other entry points that parse first.
- Does not own module file resolution or disk access; the caller supplies a `ModuleSourceLoader` to `compile_module`, and `Engine::compile_module_source` supplies `FileModuleLoader` while `DefaultCompilerService` adapts a runtime loader.
- Does not execute bytecode or implement VM behavior beyond calling `CompilerService` methods that produce modules.
- Does not add a second pass orchestration layer: all pass ordering lives in `compile_ir` and `flatten_submodules`.
- Does not write generated code caches; callers decide whether to cache a returned module keyed by `compiled_module_cache_key` or another key.
- Does not execute bytecode, cache compiled modules itself, or resolve disk files inside `Compiler`; `Engine` owns `CodeForge` caching and `FileModuleLoader` disk resolution.
- Emits `compiler_error!`, `compiler_warn!`, `compiler_info!`, `compiler_debug!`, and `compiler_trace!` macros through `oxide_log` targeting `oxide::kernel`.

## Key entry points and types

- `Compiler` (`src/compiler.rs`): builder-configured orchestration state with `Compiler::new` and `Default`. Flags default to `enable_dce = true`, `enable_regalloc = true`, `repl_persist = false`, `is_eval_script = false`, `is_source_encoded = false`, with eval helpers `has_eval_env`, `eval_with_chain_len`, `eval_chain_inner`, and `eval_super_derived` cleared.
- Builder methods (`src/compiler.rs`): `with_dce`, `with_regalloc`, `with_repl_persist`, `with_eval_script`, `with_eval_env`, `with_eval_with_chain`, `with_eval_chain_inner`, `with_eval_super_derived`, and `with_source_encoded`. Methods take and return `Self`; compilation methods take `&self`.
- `Compiler::compile(&self, &Program) -> Result<CompiledModule, String>`: emits a script `Program` with `Emitter::emit_program`, passing REPL persistence, eval-script, source-encoded, and eval environment settings, then runs `compile_ir`.
- `Compiler::compile_module(&self, &Program, module_path, loader) -> Result<CompiledModule, String>`: emits an ES module with `Emitter::emit_program_module`, runs `compile_ir`, and sets `is_es_module = true` only after success.
- `Compiler::compile_ir` (private, `src/compiler.rs`): the ordered IR-to-module pipeline shared by script and module compilation.
- `compiled_module_cache_key(source: &str) -> u64` (`src/hash/mod.rs`): production cache key; hashes source text with `rustc_hash::FxHasher`. Re-exported through `oxide_compiler::compiler`.
- `structural_hash(&Program) -> u64` and `compiled_module_hash(&Program) -> u64` (`src/hash/mod.rs`): coarse and exact AST structural hashes; re-exported through `oxide_compiler::compiler`.
- `HashDomain` and the `hash_match!` macro (`src/hash/mod.rs`): domain-tagged AST hashing across statement, expression, class element, property key, object property kind, and simple assignment target domains.
- `hash_binding_pattern` (`src/hash/mod.rs`): recursive binding-pattern hashing used when binding names are included, covering element keys, nested patterns, default expressions, holes, and rest markers.
- `flatten::flatten_submodules(&mut CompiledModule)` (`src/flatten.rs`): assigns global DFS preorder `flat_id` values and rewrites `CREATE_CLOSURE` immediate operands.
- `DefaultCompilerService` (`src/compiler_service.rs`): stateless, thread-shareable `CompilerService` implementation re-exported from the crate root; methods are `compile_script`, `compile_eval_script`, and `compile_module`.
- `EmitLoaderAdapter` (private, `src/compiler_service.rs`): bridges `oxide_runtime_api::ModuleSourceLoader` to `oxide_emit::module::ModuleSourceLoader`.
- `CompilerService` (`oxide_runtime_api`): trait implemented by `DefaultCompilerService`, with `compile_script`, `compile_eval_script`, and `compile_module`. The VM calls it for dynamic `eval`, `Function` constructor, and module compilation paths.
- `ModuleSourceLoader` (`oxide_runtime_api` and `oxide_emit::module`): loader traits connected by `EmitLoaderAdapter`.
- `compiler_log.rs`: exported logging macros targeting `oxide::kernel`; no separate logging initialization is performed here.
- `hash/` domain modules: `statement.rs`, `expression.rs`, `class.rs`, `property.rs`, and `target.rs` each hash one AST domain under the shared `hash_match!` macro and `HashDomain` tag.
- `OxideError` fields from `oxide_parser` supply the `message` strings joined by the compiler service on parse failure.
- `compile_expr_tests.rs`, `compile_stmt_tests.rs`, and related integration suites compile through `Compiler` and inspect `CompiledModule` metadata and bytecode; they do not bypass the real pipeline.

## Internal data flow

1. `Compiler::compile` calls `Emitter::new()` with the source-encoded, eval with-chain length, eval chain-inner, and eval super-derived settings, then invokes `emit_program(program, repl_persist, is_eval_script, has_eval_env)`. Emission errors return as `String`.
2. `Compiler::compile_module` calls `Emitter::new().emit_program_module(program, module_path, loader)` and then `compile_ir`. Module emission receives no script-side eval or REPL flags.
3. `compile_ir` always runs `oxide_fold::fold(&mut ir)`. Constant folding propagates and rewrites constants recursively across nested functions and does not delete instructions or remap labels.
4. When `enable_dce` is true, `compile_ir` runs `oxide_dce::dce(&mut ir)` on the top-level function. A zero-deletion outcome returns the built `Cfg` for reuse; deletion returns `None`. When `enable_dce` is false, the pipeline skips conservative DCE and has no reusable CFG.
5. When `enable_regalloc` is true and `ir.const_overflow` is false, `compile_ir` obtains a CFG, reusing the DCE CFG when present or building one with `oxide_cfg::build_cfg`. It computes `oxide_liveness::liveness`, then runs `oxide_dce::dce_precise(&mut ir, &live)`.
6. After precise DCE, `compile_ir` reuses the first CFG and live set when `PreciseOutcome::live_reusable` is true; otherwise it rebuilds the CFG and liveness because instruction indices shifted. It then calls `oxide_regalloc::alloc(&mut ir, &live2)`, propagating allocation errors unchanged.
7. After allocation, `compile_ir` rebuilds the CFG and liveness a third time because physical rewriting and inserted spills invalidate virtual-register liveness, then calls `oxide_regalloc::encode_call_window(&mut ir, &live3)`.
8. When `enable_regalloc` is false or `ir.const_overflow` is true, the entire CFG, liveness, precise DCE, allocation, and call-window chain is skipped. Constant overflow is reported by lowering as `RangeError: too many constants`; disabling allocation leaves virtual numbers for lowering, which rejects registers above 253.
9. `compile_ir` calls `oxide_ir::lower::lower_owned(ir)`, producing a `CompiledModule` or a lowering error string for constant overflow, register limits, missing labels, or jump offsets. It then calls `flatten_submodules(&mut module)` and returns the module.
10. `flatten_submodules` assigns `flat_id = 0` to a synchronous top-level module and walks child submodules in preorder with incrementing ids. For each instruction, `CREATE_CLOSURE` imm16 is interpreted as a 1-based relative child index, translated through the child's `flat_id`, and re-encoded; zero or out-of-range relative indices encode zero.
11. For async modules (`is_async` true, used for top-level await), flattening inserts an empty placeholder `CompiledModule` at `sub_modules[0]` with `flat_id = 0`, sets the entry module `flat_id = 1`, adds one to all entry `CREATE_CLOSURE` relative indices, and assigns original children starting at `flat_id = 2`.
12. `DefaultCompilerService::compile_script` parses inside `oxide_parser::with_parse_allocator` using `oxide_parser::parse` and compiles with `Compiler::new().with_source_encoded(true)`.
13. `DefaultCompilerService::compile_eval_script` parses with `parse`, rejects module source types with `"eval code may not contain import or export declarations"`, and compiles with eval-script, eval-environment, with-chain, chain-inner, super-derived, and source-encoded flags.
14. `DefaultCompilerService::compile_module` parses with `oxide_parser::parse_module`, wraps the runtime loader in `EmitLoaderAdapter`, and compiles without source-encoded mode. The adapter ignores import attributes, forwards `base_dir` and specifier to the runtime loader, and returns `ModuleKind::Js` for every resolved module.
15. Parse errors from `oxide_parser::parse` or `parse_module` are converted from `OxideError` lists to one string by joining each `e.message` with newlines.
16. `Engine::compile` and `Engine::compile_with` parse with `oxide_parser::parse`, compute `compiled_module_cache_key(source)`, and call `CodeForge::get_or_insert_with`; the provided `Compiler` flags affect how the cached module is produced. `Engine::compile_module_source` parses module grammar, uses `FileModuleLoader`, calls `Compiler::compile_module`, and bypasses `CodeForge`.
17. `oxide_cli` configures `Compiler` from command-line flags, calling `with_dce(false)` for `--no-dce`, `with_regalloc(false)` for `--no-regalloc`, and `with_repl_persist(true)` for REPL compilation.

## Contracts and invariants

- **Pipeline order.** Emission produces IR, folding always runs first, conservative DCE runs only when enabled, precise DCE consumes liveness from the current instruction stream, allocation consumes live sets from that stream, and call-window encoding consumes new liveness computed after allocation. Lowering and flattening run last regardless of optimization flags.
- **Analysis reuse.** Reusing the DCE CFG is valid only on zero deletions. Reusing precise-DCE liveness is valid only when `live_reusable` is true; any deletion requires rebuilding CFG and liveness before allocation. Allocation always requires a fresh CFG and liveness before call-window encoding.
- **Constant overflow gate.** `const_overflow` suppresses the optimization chain so lowering reports constant-pool overflow without running liveness or allocation on the oversized function. Lowering checks constants before register limits and rejects more than 65,535 constants.
- **Flag propagation.** `repl_persist`, `is_eval_script`, `has_eval_env`, eval chain settings, eval super context, and `is_source_encoded` reach `emit_program` through `Compiler`: REPL persistence makes top-level `let` and `const` write global object properties; eval-script mode makes top-level `var` and function declarations global properties with `configurable: true`; source-encoded mode marks sources produced by dynamic compilation. `compile_module` sets `is_es_module` only on success, so failed module compilation returns no partial module.
- **Cache key contract.** `compiled_module_cache_key` is a 64-bit `FxHasher` digest of source text. Identical source maps to the same key and different source, including whitespace-only changes, maps to a different key. Parse and compilation are deterministic for a given compiler configuration, so the key treats source text as the identity of the compiled module. `structural_hash` and `compiled_module_hash` are not production cache keys.
- **Structural hash granularity.** `structural_hash` ignores most binding names, including variable declarations, identifier reads, import local names, and function parameters, while including materialized names such as function names, class names, and catch parameter identifiers. `compiled_module_hash` additionally hashes binding names in identifier and destructuring forms. Both hashes include top-level and function-body directives, async/generator flags, template cooked values, spread argument shapes, assignment target member names, import phase flags, array elision and spread forms, and object spread shapes.
- **Hash domains.** Every hashed node starts with a `HashDomain` tag and a variant discriminant before payload fields, preventing cross-domain collisions between structurally identical node types. Adding an AST node requires an explicit arm in the matching domain module rather than relying on a wildcard.
- **Flattening identity.** After `flatten_submodules`, every module in the tree has a unique `flat_id` usable as a runtime flat-table index, and every `CREATE_CLOSURE` operand refers to the child's global id rather than a module-local relative index. Async modules preserve the placeholder slot at table index 0 and the entry module at index 1.
- **Loader adaptation.** `DefaultCompilerService::compile_module` yields JS-kind resolved modules through `EmitLoaderAdapter`; data module kinds are resolved by the engine's `FileModuleLoader` path instead of this adapter.
- **Error propagation.** Parse failures produce a newline-joined `String`; emission, allocation, and lowering failures propagate as `String` through `?`. `oxide_compiler` performs no error rewriting except joining parse diagnostics. `DefaultCompilerService` is stateless and safe to share as `Arc<dyn CompilerService>` across threads.
- **Compiler reuse.** `Compiler` is immutable during compilation because `compile` and `compile_module` take `&self`; one configured instance can compile multiple programs without carrying state across calls. Flags must be chosen through builder methods before compiling.
- **Lowering failures.** `lower_owned` returns string errors for constant pools over 65,535 entries or marked `const_overflow`, register operands above 253 or `n_registers` above 254, missing labels, and jump offsets outside the signed 16-bit range. `oxide_compiler` propagates these errors unchanged.
- **Directive hashing.** Top-level `Program` directives and function-body directives are hashed after statements, so strict-mode differences cannot collide in structural hashes.
- **Cache collision checks.** `CompiledModule` supports structural comparison used by `CodeForge` debug collision checks; `compiled_module_cache_key` itself hashes only source text and has no separate compiler-configuration component.

## Module relationships

- [generated/deps.md](./generated/deps.md) records `oxide_compiler` at layer 5 with normal dependencies on `oxide_bytecode`, `oxide_cfg`, `oxide_dce`, `oxide_emit`, `oxide_fold`, `oxide_ir`, `oxide_liveness`, `oxide_log`, `oxide_parser`, `oxide_regalloc`, and `oxide_runtime_api`; `oxide_code_cache` appears only as a dev-dependency.
- Reverse normal dependents are `oxide_cli`, `oxide_engine`, and `oxide_test262`. `oxide_engine` uses `compiled_module_cache_key` with `CodeForge` in `compile` and `compile_with`, and bypasses the cache in `compile_module_source`. `oxide_vm` and `oxide_builtins` consume `DefaultCompilerService` as an injected service or in tests.
- `oxide_emit` consumes the parsed AST and, for modules, `oxide_emit::module::ModuleSourceLoader`; `oxide_ir` supplies `IRFunction` and `lower_owned`; `oxide_bytecode` supplies `CompiledModule`, opcodes, and closure encoding.
- `oxide_fold`, `oxide_dce`, `oxide_cfg`, `oxide_liveness`, and `oxide_regalloc` are sequenced only by `Compiler::compile_ir`; none of the pass crates orchestrates another.
- `oxide_runtime_api::CompilerService` and `ModuleSourceLoader` define the dynamic compilation boundary implemented by `DefaultCompilerService`, while `oxide_parser` supplies `Program`, `parse`, `parse_module`, and `with_parse_allocator`.
- [overview.md](./overview.md) documents the cross-crate pipeline and cache identity rules; [GLOSSARY.md](../GLOSSARY.md) defines Compiler, Flattening, Compilation pipeline, IR, and CompiledModule.
- `oxide_cli` uses `Compiler` flags for compile and REPL modes, `oxide_engine` injects `DefaultCompilerService` into pools and standalone VMs, and `oxide_test262` compiles through `Engine`.
- `oxide_code_cache` is a dev-dependency so tests can verify hash keys as cache keys without making the compiler crate depend on the cache implementation.
- `oxide_runtime_api::CompilerService` is the abstraction seam separating dynamic compilation from `oxide_vm`; `DefaultCompilerService` is the production implementation injected by engine and pool setup.
- `oxide_parser` owns the `Program` AST and allocator scope; `oxide_compiler` borrows the AST only during emission inside the parser allocator closure supplied by callers.
- `oxide_bytecode` owns `CompiledModule` and `CREATE_CLOSURE` encoding; flattening mutates those fields through `Arc::make_mut` so shared module buffers are not changed in place.
- `oxide_compiler` has no normal dependency on `oxide_vm`, `oxide_code_cache`, or `oxide_engine`, preserving its position below the runtime and entry layers.

## Change points and verification

- Run `cargo nextest run -p oxide_compiler` for this crate. The pipeline is also exercised by `cargo nextest run -p oxide_regalloc` and downstream engine and VM test suites.
- Unit tests in `src/hash/mod.rs` verify production keys with `cache_key_distinguishes_for_statement_empty_slots`, `cache_key_stable_for_identical_source`, and `cache_key_differs_on_whitespace_only`. Unit tests in `src/flatten.rs` are `flatten_assigns_global_ids_and_rewrites_closures` and `flatten_rehomes_async_entry_to_index_one`.
- Integration tests cover expressions in `tests/compile_expr_tests.rs`, statements in `tests/compile_stmt_tests.rs`, arrows and templates in `tests/arrow_template_tests.rs`, symbol tables in `tests/symbol_table_tests.rs`, `let`/`const` hashing in `tests/let_const_tests.rs`, structural hashing in `tests/structural_hash_tests.rs`, and collision regressions in `tests/hash_collision_tests.rs`. `test_constant_pool_overflow_range_error` verifies the constant overflow path.
- `tests/structural_hash_tests.rs` covers hit/miss behavior and normalization, while `tests/hash_collision_tests.rs` verifies distinctions for array literals, meta properties, parentheses, await/yield, object literals, function names, loop forms, import expressions, import defer, destructuring, directives, async/generator flags, templates, spread arguments, assignment targets, and statement-list boundaries.
- `tests/let_const_tests.rs` verifies that `var`, `let`, and `const` declarations hash differently, and `tests/symbol_table_tests.rs` checks scoping and undeclared global handling through compiled modules.
- For end-to-end changes to flags or pipeline behavior, also run `cargo nextest run -p oxide_engine` and `cargo nextest run -p oxide_vm` where available.
- Changing `compile_ir` or `flatten_submodules` requires keeping `tests/compile_expr_tests.rs` and `tests/compile_stmt_tests.rs` passing and checking downstream register-allocation tests in `oxide_regalloc`.
- Changing pass order or gating requires checking the CFG and liveness reuse conditions in `compile_ir`, the `const_overflow` bypass, and the call-window recomputation after `alloc`.
- Adding or changing AST node hashing requires adding explicit arms in the matching `src/hash/` domain module and adding collision tests that distinguish new shapes and payload fields. Update both `structural_hash` and `compiled_module_hash` expectations when binding-name handling changes.
- Changing `Compiler` flags requires updating builder methods, `compile` emission arguments, `DefaultCompilerService` call sites, and engine or CLI callers that construct configured compilers.
- Changing module loading requires coordinating `EmitLoaderAdapter`, `oxide_runtime_api::ModuleSourceLoader`, `oxide_emit::module::ModuleSourceLoader`, and the engine's `FileModuleLoader`.
- Changing `flatten_submodules` or `CREATE_CLOSURE` encodings requires updating VM flat-table construction and closure call resolution together, and keeping async placeholder layout intact.
- Update [overview.md](./overview.md) when pipeline order, cache identity, or flattening behavior changes, and regenerate [generated/deps.md](./generated/deps.md) when crate dependencies change.

## Known gaps

- `DefaultCompilerService`'s `EmitLoaderAdapter` ignores import attributes and always returns `ModuleKind::Js`; only the engine's disk loader maps JSON, text, and bytes attributes to other module kinds.
- `compiled_module_cache_key` hashes source text rather than the compiled artifact or compiler configuration; callers that compile the same source with different `Compiler` flags must not mix keys across configurations.
