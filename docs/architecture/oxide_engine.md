# oxide_engine — compile-and-run convenience layer

`crates/oxide_engine` (layer 13; normal dependencies: `oxide_builtins`, `oxide_builtins_primitives`, `oxide_bytecode`, `oxide_compiler`, `oxide_emit`, `oxide_host`, `oxide_kernel`, `oxide_parser`, `oxide_runtime_api`, `oxide_types`, `oxide_vm`)

## Responsibilities and boundaries

- Provides `Engine`, the convenience layer that combines a shared `KernelCore`, a reusable
  `VmPool`, compilation, caching, and execution.
- Owns the lifecycle binding between one `KernelCore` and all VMs created or borrowed through
  that engine.
- Exposes script compilation with `CodeForge` caching, module compilation with a disk loader,
  direct evaluation, pool borrowing, and standalone VM creation.
- Supplies `FileModuleLoader`, which resolves ES module dependencies from the filesystem.
- Does not own parsing, IR generation, optimization, bytecode execution, or built-in
  implementations; it delegates to `oxide_parser`, `oxide_compiler`, `oxide_vm`, and
  `oxide_kernel`.
- Does not expose fine-grained VM state or per-instruction controls; callers that need them
  use `Vm` directly through `Engine::spawn` or `Engine::new_vm`.

## Key entry points and types

- `Engine` (`crates/oxide_engine/src/lib.rs`): holds `Arc<KernelCore>` and `Arc<VmPool>`.
  `Engine::new(KernelConfig)` creates the kernel, creates the pool with configured bounds,
  and prewarms pool VMs.
- `Engine::compile(&self, source)` and `Engine::compile_with(&self, source, &Compiler)`:
  parse with `oxide_parser::parse`, compute `compiled_module_cache_key(source)`, and use
  `KernelCore::code_forge().get_or_insert_with(...)` to share compiled modules.
- `Engine::compile_module_source(&self, source, module_path)`: parse with module grammar,
  compile with `Compiler::compile_module`, and resolve relative or leading-slash specifiers
  through `FileModuleLoader`; this path bypasses `CodeForge`.
- `Engine::eval(&self, source)`: compile, borrow a `VmGuard`, run the module, and return the
  completion value as `Result<JsValue, String>`.
- `Engine::spawn(&self) -> VmGuard`: borrow a VM from the pool. `Engine::new_vm(&self) -> Vm`:
  create an unpooled VM with the same kernel and `DefaultCompilerService`.
- `Engine::kernel(&self)` and `Engine::pool(&self)`: read-only access to shared kernel and
  pool handles.
- `FileModuleLoader` (`crates/oxide_engine/src/lib.rs`): implementation of the emission
  `ModuleSourceLoader` trait. It maps local `.json`, text, and bytes imports to the matching
  `ModuleKind`, resolves relative paths against the importing module directory, and treats a
  leading `/` as an absolute source path after stripping the slash.

## Internal data flow

1. `Engine::new` constructs `KernelCore` from `KernelConfig`, then builds `VmPool` with
   `DefaultCompilerService` and the configured minimum and maximum pool sizes.
2. `compile`/`compile_with` parse source inside `oxide_parser::with_parse_allocator`, compute
   the source-text cache key, and obtain an `Arc<CompiledModule>` from the shared
   `CodeForge`. On a miss the supplied `Compiler` runs the full emission, optimization,
   lowering, and flattening pipeline; on a hit the cached module is reused.
3. Module compilation uses `parse_module` and `Compiler::compile_module`, with
   `FileModuleLoader` reading dependencies from disk. The result is not cached because
   resolving relative imports depends on `module_path` as well as source text.
4. `eval` obtains a module, calls `pool.spawn()` for a `VmGuard`, invokes `Vm::run`, and
   returns the completion value or error string. Dropping the guard either resets and returns
   the VM to the pool or discards a dirty VM.
5. `new_vm` creates a standalone `Vm` with the shared kernel and installs
   `DefaultCompilerService`, so dynamic `eval`/`Function` paths work without pool ownership.
6. `Engine::spawn` is the common entry for callers that need custom execution setup, such as
   the CLI server, test262 workers, and tests that run modules directly on a borrowed VM.

## Contracts and invariants

- **Shared kernel, isolated VMs.** All VMs created by one engine share the same
  `KernelCore` for interned keys, shapes, code cache, and property templates, while each VM
  owns its session state and is isolated by `full_reset` on pool return.
- **Cached scripts, uncached modules.** Script compilation is keyed by source text through
  `CodeForge`; module compilation is path-dependent and never uses that cache. Callers that
  vary compiler flags for identical source must use separate cache boundaries or avoid
  sharing an engine cache across configurations.
- **Module loader boundary.** `FileModuleLoader` implements the emission loader trait and
  reads local files only; it does not perform network resolution or package-manager lookup.
- **Pool ownership.** `Engine` keeps the pool and kernel alive through `Arc`; `VmGuard`
  returns clean VMs to the pool and discards dirty ones on drop.
- **Error representation.** Parse and compile errors are flattened to newline-joined strings;
  runtime failures return `Result<JsValue, String>`. Callers decide how to display or classify
  those strings.
- **Service injection.** Pooled and standalone VMs both receive `DefaultCompilerService`;
  callers using raw `Vm` APIs outside `Engine` must inject a compiler service themselves for
  dynamic compilation.
- **Logging.** `KernelCore::new` initializes logging; `Engine` does not own a subscriber or
  log file policy beyond passing `KernelConfig`.

## Module relationships

- [generated/deps.md](./generated/deps.md) places `oxide_engine` at layer 6 with normal
  dependencies on `oxide_bytecode`, `oxide_compiler`, `oxide_emit`, `oxide_kernel`,
  `oxide_parser`, `oxide_types`, and `oxide_vm`.
- Normal dependents are `oxide_cli` and `oxide_test262`; the CLI and test262 runner both
  construct engines rather than calling compiler or VM crates directly for normal execution.
- `oxide_compiler` supplies `Compiler`, `compiled_module_cache_key`, and
  `DefaultCompilerService`; `oxide_vm` supplies `Vm`, `VmPool`, `VmGuard`, and execution;
  `oxide_kernel` supplies `KernelCore` and `KernelConfig`.
- `oxide_ir`, `oxide_fold`, and analysis pass crates are reached through `oxide_compiler`;
  `oxide_types` supplies values and object types used in `Engine` signatures.

## Change points and verification

- Changing cache behavior requires updating `Engine::compile*`, `CodeForge` call sites, and
  tests that rely on shared `Arc<CompiledModule>` identity or on script/module cache
  separation.
- Changing module resolution or module kind mapping requires updating `FileModuleLoader`,
  `oxide_runtime_api::ModuleSourceLoader`, and `oxide_compiler`'s loader adapter.
- Changing pool ownership or reset behavior requires auditing `VmPool`, `VmGuard`,
  `Vm::full_reset`, and engine lifecycle tests.
- Changing compiler flag propagation requires checking `Engine::compile_with`, CLI flag
  mapping, and eval/REPL call paths.
- Verify with `cargo nextest run -p oxide_engine`; downstream CLI and test262 suites exercise
  the engine end to end.

## Known gaps

- The engine is a process-local convenience layer; it does not provide cross-process pooling
  or persistent code cache storage.
- Module compilation reads files through a fixed loader and does not expose a general
  plugin-style loader hook on `Engine` itself.
- Parse and compile failures are exposed as flattened strings, so structured error kinds are
  not available to callers through `Engine` methods.
